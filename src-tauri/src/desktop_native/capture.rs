//! Window capture through WGC, including occluded windows. No desktop pixels or
//! on-disk image files are needed. Every resource closes on success and failure.
use super::pixels::{self, FrameRgba, RegionBox, RegionDiff};
use super::Deadline;
use std::{
    cell::{Cell, RefCell},
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::Interface,
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        Imaging::{BitmapAlphaMode, BitmapEncoder, BitmapPixelFormat},
    },
    Storage::Streams::{DataReader, InMemoryRandomAccessStream},
    Win32::{
        Foundation::{HMODULE, HWND},
        Graphics::{Direct3D::*, Direct3D11::*, Dxgi::IDXGIDevice},
        System::WinRT::{Direct3D11::*, Graphics::Capture::IGraphicsCaptureItemInterop},
    },
};

/// PNG payloads larger than this threshold are re-encoded to JPEG via WinRT WIC
/// (keeping exact pixel dimensions so coordinates never shift).
const JPEG_FALLBACK_THRESHOLD_BYTES: usize = 512 * 1024;

thread_local! {
    static REUSE_DEVICE: Cell<bool> = const { Cell::new(false) };
    static CACHED_D3D: RefCell<Option<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice)>> =
        const { RefCell::new(None) };
}

// Only the long-lived desktop worker reuses a device across captures. Other
// threads own their stream until it closes. Deferring the final D3D release
// to a Windows TLS destructor can hang a short-lived thread after COM teardown.
pub(super) fn with_device_cache(run: impl FnOnce()) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            REUSE_DEVICE.set(false);
            clear_cached_d3d();
        }
    }
    REUSE_DEVICE.set(true);
    let _reset = Reset;
    run();
}

fn create_d3d_device() -> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice), String> {
    unsafe {
        let mut device = None;
        let mut context = None;
        // WARP also supports desktops without a hardware D3D adapter (e.g. RDP).
        let create = |driver, device: &mut _, context: &mut _| {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(device),
                None,
                Some(context),
            )
        };
        create(D3D_DRIVER_TYPE_HARDWARE, &mut device, &mut context)
            .or_else(|_| create(D3D_DRIVER_TYPE_WARP, &mut device, &mut context))
            .map_err(err)?;
        let device = device.ok_or("D3D device unavailable")?;
        let context = context.ok_or("D3D context unavailable")?;
        let dxgi: IDXGIDevice = device.cast().map_err(err)?;
        let direct: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
            .and_then(|v| v.cast())
            .map_err(err)?;
        Ok((device, context, direct))
    }
}

fn get_or_create_d3d() -> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice), String> {
    if !REUSE_DEVICE.get() {
        return create_d3d_device();
    }
    let cached = CACHED_D3D.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some((dev, ctx, direct)) = guard.as_ref() {
            if unsafe { dev.GetDeviceRemovedReason() }.is_ok() {
                return Some((dev.clone(), ctx.clone(), direct.clone()));
            }
            *guard = None;
        }
        None
    });
    if let Some(existing) = cached {
        return Ok(existing);
    }
    let created = create_d3d_device()?;
    CACHED_D3D.with(|slot| {
        *slot.borrow_mut() = Some((created.0.clone(), created.1.clone(), created.2.clone()));
    });
    Ok(created)
}

fn clear_cached_d3d() {
    CACHED_D3D.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn err(e: impl std::fmt::Display) -> String {
    format!("Window capture unavailable: {e}")
}
struct Pool(Direct3D11CaptureFramePool);
impl Drop for Pool {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}
struct Session(GraphicsCaptureSession);
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}
/// WGC SystemRelativeTime and QPC share the same monotonic clock.
/// Convert ticks to 100 ns units without overflowing on long uptimes.
fn frame_fence() -> Result<i64, String> {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut ticks, mut hz) = (0, 0);
    unsafe {
        QueryPerformanceFrequency(&mut hz).map_err(err)?;
        QueryPerformanceCounter(&mut ticks).map_err(err)?;
    }
    if hz <= 0 || ticks < 0 {
        return Err("Invalid capture clock".into());
    }
    Ok((i128::from(ticks) * 10_000_000 / i128::from(hz)) as i64)
}

pub(crate) struct WindowStream {
    session: Session,
    pool: Pool,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    size: windows::Graphics::SizeInt32,
    staging: parking_lot::Mutex<
        Option<(
            ID3D11Texture2D,
            u32,
            u32,
            windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
        )>,
    >,
}
impl WindowStream {
    pub(crate) fn set_watch_interval(&self) {
        // Optional on older Windows. Never suppress the system's capture border.
        let _ = self
            .session
            .0
            .SetMinUpdateInterval(windows::Foundation::TimeSpan {
                Duration: 5_000_000,
            });
        let _ = self.session.0.SetIncludeSecondaryWindows(false);
    }
    pub(crate) fn new(hwnd: HWND) -> Result<Self, String> {
        unsafe {
            let factory: IGraphicsCaptureItemInterop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .map_err(err)?;
            let item: GraphicsCaptureItem = factory.CreateForWindow(hwnd).map_err(err)?;
            Self::from_item(item)
        }
    }
    /// Capture one monitor. Display-affinity exclusions are honored, so our own
    /// windows stay out of the desktop stream.
    pub(crate) fn new_monitor(
        hmonitor: windows::Win32::Graphics::Gdi::HMONITOR,
    ) -> Result<Self, String> {
        unsafe {
            let factory: IGraphicsCaptureItemInterop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .map_err(err)?;
            let item: GraphicsCaptureItem = factory.CreateForMonitor(hmonitor).map_err(err)?;
            Self::from_item(item)
        }
    }
    fn from_item(item: GraphicsCaptureItem) -> Result<Self, String> {
        if !GraphicsCaptureSession::IsSupported().map_err(err)? {
            return Err("Windows Graphics Capture is unsupported on this system".into());
        }
        let size = item.Size().map_err(err)?;
        if size.Width <= 0
            || size.Height <= 0
            || size.Width as u64 * size.Height as u64 > 32_000_000
        {
            return Err("Capture dimensions are invalid or too large".into());
        }
        let (device, context, pool) = match get_or_create_d3d().and_then(|(d, c, direct)| {
            Direct3D11CaptureFramePool::CreateFreeThreaded(
                &direct,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                size,
            )
            .map(|p| (d, c, p))
            .map_err(err)
        }) {
            Ok(v) => v,
            Err(_) => {
                clear_cached_d3d();
                let (d, c, direct) = get_or_create_d3d()?;
                let p = Direct3D11CaptureFramePool::CreateFreeThreaded(
                    &direct,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    2,
                    size,
                )
                .map_err(err)?;
                (d, c, p)
            }
        };
        let pool = Pool(pool);
        let session = pool.0.CreateCaptureSession(&item).map_err(err)?;
        let session = Session(session);
        let _ = session.0.SetIsCursorCaptureEnabled(false);
        session.0.StartCapture().map_err(err)?;
        Ok(Self {
            session,
            pool,
            device,
            context,
            size,
            staging: parking_lot::Mutex::new(None),
        })
    }
    fn read_frame(
        &self,
        raw_frame: Direct3D11CaptureFrame,
        region: Option<RegionBox>,
        deadline: &Deadline,
    ) -> Result<(Vec<u8>, u32, u32), String> {
        unsafe {
            struct Frame(Direct3D11CaptureFrame);
            impl Drop for Frame {
                fn drop(&mut self) {
                    let _ = self.0.Close();
                }
            }
            let frame = Frame(raw_frame);
            let content = frame.0.ContentSize().map_err(err)?;
            if content != self.size {
                return Err("Window resized during capture; observe again".into());
            }
            let access: IDirect3DDxgiInterfaceAccess =
                frame.0.Surface().and_then(|s| s.cast()).map_err(err)?;
            let source: ID3D11Texture2D = access.GetInterface().map_err(err)?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            source.GetDesc(&mut desc);
            let full = RegionBox {
                x0: 0,
                y0: 0,
                x1: self.size.Width as u32,
                y1: self.size.Height as u32,
            };
            let area = region.unwrap_or(full);
            if area.x0 >= area.x1
                || area.y0 >= area.y1
                || area.x1 > full.x1
                || area.y1 > full.y1
                || desc.Width < full.x1
                || desc.Height < full.y1
            {
                return Err("Invalid capture region".into());
            }
            let (width, height) = (area.x1 - area.x0, area.y1 - area.y0);
            let staging = {
                let mut cached = self.staging.lock();
                let reusable = cached.as_ref().is_some_and(|(_, w, h, fmt)| {
                    *w == width && *h == height && *fmt == desc.Format
                });
                if !reusable {
                    let mut staging_desc = desc;
                    staging_desc.Width = width;
                    staging_desc.Height = height;
                    staging_desc.Usage = D3D11_USAGE_STAGING;
                    staging_desc.BindFlags = 0;
                    staging_desc.MiscFlags = 0;
                    staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                    let mut created = None;
                    self.device
                        .CreateTexture2D(&staging_desc, None, Some(&mut created))
                        .map_err(err)?;
                    let tex = created.ok_or("Cannot allocate capture staging texture")?;
                    *cached = Some((tex, width, height, desc.Format));
                }
                cached.as_ref().unwrap().0.clone()
            };
            // Keep full frames on the GPU for point checks. Only the checked
            // rectangle crosses the staging boundary and needs BGRA conversion.
            let source_box = D3D11_BOX {
                left: area.x0,
                top: area.y0,
                right: area.x1,
                bottom: area.y1,
                front: 0,
                back: 1,
            };
            self.context
                .CopySubresourceRegion(&staging, 0, 0, 0, 0, &source, 0, Some(&source_box));
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(err)?;
            struct Map<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
            impl Drop for Map<'_> {
                fn drop(&mut self) {
                    unsafe {
                        self.0.Unmap(self.1, 0);
                    }
                }
            }
            let _map = Map(&self.context, &staging);
            if mapped.RowPitch < width * 4 || mapped.pData.is_null() {
                return Err("Invalid captured texture layout".into());
            }
            let mut rgba = vec![0u8; width as usize * height as usize * 4];
            for y in 0..height as usize {
                deadline.check()?;
                let row = std::slice::from_raw_parts(
                    (mapped.pData as *const u8).add(y * mapped.RowPitch as usize),
                    width as usize * 4,
                );
                for (src, dst) in row.chunks_exact(4).zip(
                    rgba[y * width as usize * 4..(y + 1) * width as usize * 4].chunks_exact_mut(4),
                ) {
                    dst.copy_from_slice(&[src[2], src[1], src[0], 255]);
                }
            }
            Ok((rgba, width, height))
        }
    }
    pub(crate) fn next_rgba(&self, deadline: &Deadline) -> Result<(Vec<u8>, u32, u32), String> {
        self.next_rgba_in(None, deadline)
    }
    pub(super) fn dimensions(&self) -> (u32, u32) {
        (self.size.Width as u32, self.size.Height as u32)
    }
    pub(super) fn next_region(
        &self,
        region: RegionBox,
        deadline: &Deadline,
    ) -> Result<FrameRgba, String> {
        let (rgba, width, height) = self.next_rgba_in(Some(region), deadline)?;
        Ok(FrameRgba {
            width,
            height,
            rgba,
        })
    }
    fn next_rgba_in(
        &self,
        region: Option<RegionBox>,
        deadline: &Deadline,
    ) -> Result<(Vec<u8>, u32, u32), String> {
        deadline.check()?;
        let started = Instant::now();
        let frame = loop {
            deadline.check()?;
            if let Ok(frame) = self.pool.0.TryGetNextFrame() {
                break frame;
            }
            if started.elapsed() > Duration::from_millis(1500) {
                return Err(
                    "Window produced no capture frame (minimized, protected, or unavailable)"
                        .into(),
                );
            }
            thread::sleep(Duration::from_millis(10));
        };
        self.read_frame(frame, region, deadline)
    }
    pub(crate) fn next_frame(&self, deadline: &Deadline) -> Result<FrameRgba, String> {
        let (rgba, width, height) = self.next_rgba(deadline)?;
        Ok(FrameRgba {
            width,
            height,
            rgba,
        })
    }
    /// Non-blocking drain returning only the newest eligible patch.
    fn drain_after(
        &self,
        fence: Option<i64>,
        region: RegionBox,
        deadline: &Deadline,
    ) -> Result<Option<FrameRgba>, String> {
        deadline.check()?;
        let mut latest: Option<Direct3D11CaptureFrame> = None;
        // This pool has two buffers. Bound draining even if the producer never stops.
        for _ in 0..2 {
            let Ok(frame) = self.pool.0.TryGetNextFrame() else {
                break;
            };
            if let Some(cutoff) = fence {
                if !frame
                    .SystemRelativeTime()
                    .is_ok_and(|t| t.Duration > cutoff)
                {
                    let _ = frame.Close();
                    continue;
                }
            }
            if let Some(prev) = latest.replace(frame) {
                let _ = prev.Close();
            }
        }
        let Some(frame) = latest else {
            return Ok(None);
        };
        let (rgba, width, height) = self.read_frame(frame, Some(region), deadline)?;
        Ok(Some(FrameRgba {
            width,
            height,
            rgba,
        }))
    }
}

/// A single plan step owns this stream. A queued preview or hover repaint
/// cannot serve as evidence that the subsequent input changed the window.
pub(super) struct RegionCheck {
    stream: WindowStream,
    area: RegionBox,
    baseline: FrameRgba,
    fence: Option<i64>,
}

impl RegionCheck {
    pub(super) fn start(hwnd: HWND, x: i32, y: i32, deadline: &Deadline) -> Result<Self, String> {
        let stream = WindowStream::new(hwnd)?;
        let (w, h) = stream.dimensions();
        if x < 0 || y < 0 || x as u32 >= w || y as u32 >= h {
            return Err("Target outside captured content".into());
        }
        let area = pixels::box_around(x, y, w, h, pixels::DEFAULT_RADIUS);
        let baseline = stream.next_region(area, deadline)?;
        Ok(Self {
            stream,
            area,
            baseline,
            fence: None,
        })
    }

    pub(super) fn mark_input(&mut self, deadline: &Deadline) -> Result<(), String> {
        if let Some(latest) = self.stream.drain_after(None, self.area, deadline)? {
            self.baseline = latest;
        }
        self.fence = Some(frame_fence()?);
        Ok(())
    }

    fn compare(&self, current: &FrameRgba) -> RegionDiff {
        pixels::compare_region(
            &self.baseline,
            current,
            None,
            pixels::CHANNEL_THRESHOLD,
            pixels::MIN_PIXELS,
            pixels::MIN_SIDE,
        )
    }

    pub(super) fn sample(&self, deadline: &Deadline) -> Result<Option<RegionDiff>, String> {
        let cutoff = self.fence.ok_or("Missing input timestamp")?;
        let fresh = self
            .stream
            .drain_after(Some(cutoff), self.area, deadline)?;
        Ok(fresh.map(|patch| self.compare(&patch)))
    }

    pub(super) fn resample(&self, hwnd: HWND, deadline: &Deadline) -> Result<RegionDiff, String> {
        let stream = WindowStream::new(hwnd)?;
        if stream.dimensions() != self.stream.dimensions() {
            return Err("Window resized between captures".into());
        }
        Ok(self.compare(&stream.next_region(self.area, deadline)?))
    }
}

fn encode_png_fast(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(err)?;
        writer.write_image_data(rgba).map_err(err)?;
    }
    Ok(bytes)
}

fn encode_jpeg_winrt(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let stream = InMemoryRandomAccessStream::new().map_err(err)?;
    let encoder_id = BitmapEncoder::JpegEncoderId().map_err(err)?;
    let encoder = BitmapEncoder::CreateAsync(encoder_id, &stream)
        .map_err(err)?
        .get()
        .map_err(err)?;
    encoder
        .SetPixelData(
            BitmapPixelFormat::Rgba8,
            BitmapAlphaMode::Ignore,
            width,
            height,
            96.0,
            96.0,
            rgba,
        )
        .map_err(err)?;
    encoder.FlushAsync().map_err(err)?.get().map_err(err)?;
    let size = stream.Size().map_err(err)? as u32;
    if size == 0 {
        let _ = stream.Close();
        return Err("Empty JPEG stream".into());
    }
    let input = stream.GetInputStreamAt(0).map_err(err)?;
    let reader = DataReader::CreateDataReader(&input).map_err(err)?;
    let _ = reader.LoadAsync(size).map_err(err)?.get().map_err(err)?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes).map_err(err)?;
    let _ = reader.Close();
    let _ = stream.Close();
    Ok(bytes)
}

pub(crate) fn window_rgba(hwnd: HWND, deadline: &Deadline) -> Result<FrameRgba, String> {
    deadline.check()?;
    let stream = WindowStream::new(hwnd)?;
    stream.next_frame(deadline)
}

#[allow(dead_code)]
pub fn window_png(hwnd: HWND, deadline: &Deadline) -> Result<(Vec<u8>, u32, u32), String> {
    deadline.check()?;
    let stream = WindowStream::new(hwnd)?;
    let (rgba, width, height) = stream.next_rgba(deadline)?;
    let bytes = encode_png_fast(&rgba, width, height)?;
    Ok((bytes, width, height))
}

/// Capture window image using fast PNG for crisp small windows, automatically
/// falling back to lossless-dimension JPEG when PNG exceeds 512 KB.
pub fn window_image(
    hwnd: HWND,
    deadline: &Deadline,
) -> Result<(Vec<u8>, &'static str, u32, u32), String> {
    deadline.check()?;
    let stream = WindowStream::new(hwnd)?;
    let (rgba, width, height) = stream.next_rgba(deadline)?;
    let png_bytes = encode_png_fast(&rgba, width, height)?;
    if png_bytes.len() > JPEG_FALLBACK_THRESHOLD_BYTES {
        if let Ok(jpeg_bytes) = encode_jpeg_winrt(&rgba, width, height) {
            if !jpeg_bytes.is_empty() && jpeg_bytes.len() < png_bytes.len() {
                return Ok((jpeg_bytes, "image/jpeg", width, height));
            }
        }
    }
    Ok((png_bytes, "image/png", width, height))
}
