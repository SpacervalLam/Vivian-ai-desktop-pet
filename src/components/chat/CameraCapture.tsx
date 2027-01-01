import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

export interface CameraCaptureProps {
  open: boolean;
  onClose: () => void;
  onCaptured: (base64Data: string, mime: string) => void;
}

/**
 * 摄像头拍摄模态：
 * - 顶部预留 60px 安全区，避开状态栏、灵动岛与 39px 屏幕圆角
 * - 支持 Esc 关闭、拍照预览、重拍、前后摄像头切换
 */
const CameraCapture: React.FC<CameraCaptureProps> = ({ open, onClose, onCaptured }) => {
  const videoRef = useRef<HTMLVideoElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [ready, setReady] = useState(false);
  const [capturedDataUrl, setCapturedDataUrl] = useState<string | null>(null);
  const [facingMode, setFacingMode] = useState<'user' | 'environment'>('environment');
  const { t } = useTranslation();

  useEffect(() => {
    if (!open) {
      setCapturedDataUrl(null);
      return;
    }
    if (capturedDataUrl) return;

    let disposed = false;
    let active: MediaStream | undefined;
    let video: HTMLVideoElement | null = null;
    const release = () => {
      active?.getTracks().forEach(track => track.stop());
      if (video && video.srcObject === active) video.srcObject = null;
      active = undefined;
    };
    setError(null);
    setReady(false);
    void (async () => {
      if (!navigator.mediaDevices?.getUserMedia) {
        setError(t('chat.camera_no_device', { defaultValue: '未检测到摄像头设备' }));
        return;
      }
      try {
        active = await navigator.mediaDevices.getUserMedia({
          video: { facingMode, width: { ideal: 1920 }, height: { ideal: 1080 } },
          audio: false,
        });
        // A late grant belongs only to the request that opened this preview.
        if (disposed || !videoRef.current) { release(); return; }
        video = videoRef.current;
        video.srcObject = active;
        await video.play();
        if (!disposed) setReady(true);
      } catch (e) {
        release();
        if (disposed) return;
        const errName = (e as DOMException)?.name ?? '';
        if (errName === 'NotAllowedError' || errName === 'SecurityError') {
          setError(t('chat.camera_denied', { defaultValue: '无法访问摄像头，请检查系统权限设置' }));
        } else if (errName === 'NotFoundError' || errName === 'OverconstrainedError') {
          setError(t('chat.camera_no_device', { defaultValue: '未检测到摄像头设备' }));
        } else {
          setError(t('chat.camera_failed', { error: String(e), defaultValue: '摄像头错误：{{error}}' }));
        }
      }
    })();
    return () => {
      disposed = true;
      release();
    };
  }, [open, facingMode, capturedDataUrl, t]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, onClose]);

  const handleCapture = useCallback(() => {
    const video = videoRef.current;
    if (!video || !video.videoWidth) return;
    const canvas = document.createElement('canvas');
    canvas.width = video.videoWidth;
    canvas.height = video.videoHeight;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.drawImage(video, 0, 0, canvas.width, canvas.height);
    setCapturedDataUrl(canvas.toDataURL('image/png'));
  }, []);

  const handleUse = useCallback(() => {
    if (!capturedDataUrl) return;
    const match = capturedDataUrl.match(/^data:([^;]+);base64,(.+)$/);
    if (!match) return;
    onCaptured(match[2], match[1]);
    onClose();
  }, [capturedDataUrl, onCaptured, onClose]);

  const handleSwitch = useCallback(() => {
    setFacingMode((m) => (m === 'user' ? 'environment' : 'user'));
  }, []);

  if (!open) return null;

  if (capturedDataUrl) {
    return (
      <div className="chat-camera-modal" role="dialog" aria-modal="true">
        <div className="chat-camera-preview">
          <img src={capturedDataUrl} alt="captured" />
        </div>
        <div className="chat-camera-preview-actions">
          <button type="button" className="chat-camera-retake-btn" onClick={() => setCapturedDataUrl(null)}>
            {t('chat.capture_retake', { defaultValue: '重拍' })}
          </button>
          <button type="button" className="chat-camera-use-btn" onClick={handleUse}>
            {t('chat.capture_use', { defaultValue: '使用' })}
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="chat-camera-modal" role="dialog" aria-modal="true">
      <div className="chat-camera-stage">
        {error ? (
          <div className="chat-camera-error">{error}</div>
        ) : (
          <video
            ref={videoRef}
            autoPlay
            playsInline
            muted
            style={{
              width: '100%', height: '100%',
              objectFit: 'cover',
              transform: facingMode === 'user' ? 'scaleX(-1)' : 'none',
            }}
          />
        )}
        <div className="chat-camera-topbar">
          <button
            type="button"
            className="chat-camera-icon-btn"
            onClick={onClose}
            aria-label={t('chat.capture_close', { defaultValue: '关闭' })}
          >
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round"><path d="M18 6L6 18M6 6l12 12" /></svg>
          </button>
          <button
            type="button"
            className="chat-camera-icon-btn"
            onClick={handleSwitch}
            aria-label={t('chat.capture_switch', { defaultValue: '切换摄像头' })}
          >
            <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
              <path d="M11 19H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h5" /><path d="M13 5h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2h-5" />
              <circle cx="12" cy="12" r="3" /><path d="m18 22-3-3 3-3" /><path d="m6 2 3 3-3 3" />
            </svg>
          </button>
        </div>
      </div>

      <div className="chat-camera-footer">
        <button
          type="button"
          className="chat-camera-shutter"
          onClick={handleCapture}
          disabled={!!error || !ready}
          aria-label={t('chat.capture_capture', { defaultValue: '拍照' })}
        >
          <span />
        </button>
      </div>
    </div>
  );
};

export default CameraCapture;
