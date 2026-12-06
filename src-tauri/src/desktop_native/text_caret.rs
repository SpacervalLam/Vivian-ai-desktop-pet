use super::Deadline;
use crate::desktop_contract::ScreenBounds;
use ::windows::core::{Interface, BOOL};
use ::windows::Win32::{
    Foundation::{HWND, RECT},
    System::{Com::CoTaskMemFree, Ole::SafeArrayDestroy, Variant::VARIANT},
    UI::{
        Accessibility::*,
        Controls::{STATE_SYSTEM_INVISIBLE, STATE_SYSTEM_OFFSCREEN},
        WindowsAndMessaging::*,
    },
};

pub(super) fn read(
    uia: Option<&IUIAutomation>,
    foreground: isize,
    control: isize,
    deadline: &Deadline,
) -> Option<ScreenBounds> {
    unsafe {
        let host = HWND(foreground as _);
        let focused = HWND(control as _);
        if !same_focus(host, focused) {
            return None;
        }
        let mut viewport = RECT::default();
        GetWindowRect(host, &mut viewport).ok()?;
        let within_editor = |rect: RECT| {
            let left = rect.left.max(viewport.left);
            let top = rect.top.max(viewport.top);
            let width = rect.right.min(viewport.right).checked_sub(left)?;
            let height = rect.bottom.min(viewport.bottom).checked_sub(top)?;
            (width > 0 && height >= 4 && height <= 320).then_some(ScreenBounds {
                left,
                top,
                width,
                height,
            })
        };

        // Chromium can expose the caret as an MSAA object without creating a Win32 caret.
        let mut bounds = None;
        if !focused.0.is_null() && GetAncestor(focused, GA_ROOT) == host {
            bounds = accessible_caret(focused).and_then(within_editor);
        }
        if bounds.is_none() && host != focused && deadline.check().is_ok() {
            bounds = accessible_caret(host).and_then(within_editor);
        }
        if bounds.is_none() && deadline.check().is_ok() {
            bounds = focused_text_bounds(uia?, deadline).and_then(within_editor);
        }
        if !same_focus(host, focused) || deadline.check().is_err() {
            return None;
        }
        bounds
    }
}

unsafe fn same_focus(host: HWND, expected: HWND) -> bool {
    if GetForegroundWindow() != host {
        return false;
    }
    if expected.0.is_null() {
        return true;
    }
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    GetGUIThreadInfo(0, &mut info).is_ok() && info.hwndFocus == expected
}

unsafe fn accessible_caret(window: HWND) -> Option<RECT> {
    let mut object = std::ptr::null_mut();
    AccessibleObjectFromWindow(window, OBJID_CARET.0 as u32, &IAccessible::IID, &mut object)
        .ok()?;
    if object.is_null() {
        return None;
    }
    let caret = IAccessible::from_raw(object);
    let child = VARIANT::from(CHILDID_SELF as i32);
    let state = i32::try_from(&caret.get_accState(&child).ok()?).ok()? as u32;
    if state & (STATE_SYSTEM_INVISIBLE.0 | STATE_SYSTEM_OFFSCREEN.0) != 0 {
        return None;
    }
    let (mut left, mut top, mut width, mut height) = (0, 0, 0, 0);
    caret
        .accLocation(&mut left, &mut top, &mut width, &mut height, &child)
        .ok()?;
    if width < 0 || !(4..=300).contains(&height) {
        return None;
    }
    Some(RECT {
        left,
        top,
        right: left.checked_add(width.max(1))?,
        bottom: top.checked_add(height)?,
    })
}

unsafe fn focused_text_bounds(uia: &IUIAutomation, deadline: &Deadline) -> Option<RECT> {
    let element = uia.GetFocusedElement().ok()?;
    if element.CurrentIsPassword().ok()?.as_bool() {
        return None;
    }
    deadline.check().ok()?;
    if let Some(rect) = uia_caret_rect(uia, &element, deadline) {
        return Some(rect);
    }

    deadline.check().ok()?;
    if element.CurrentControlType().ok()? != UIA_EditControlTypeId {
        let value = element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()?;
        if value.CurrentIsReadOnly().ok()?.as_bool() {
            return None;
        }
    }
    let rect = element.CurrentBoundingRectangle().ok()?;
    (rect.bottom.checked_sub(rect.top)? <= 320).then_some(rect)
}

unsafe fn uia_caret_rect(
    uia: &IUIAutomation,
    element: &IUIAutomationElement,
    deadline: &Deadline,
) -> Option<RECT> {
    let mut active = BOOL::default();
    let caret = element
        .GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id)
        .and_then(|pattern| pattern.GetCaretRange(&mut active))
        .ok()
        .filter(|_| active.as_bool());
    deadline.check().ok()?;
    let range = match caret {
        Some(range) => range,
        None => {
            let text = element
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?;
            let selection = text.GetSelection().ok()?;
            if selection.Length().ok()? != 1 {
                return None;
            }
            let range = selection.GetElement(0).ok()?;
            if range
                .CompareEndpoints(
                    TextPatternRangeEndpoint_Start,
                    &range,
                    TextPatternRangeEndpoint_End,
                )
                .ok()?
                != 0
            {
                return None;
            }
            range
        }
    };
    // A zero-length UIA range has no bounding box. Protect an adjacent visible glyph.
    for (endpoint, direction) in [
        (TextPatternRangeEndpoint_End, 1),
        (TextPatternRangeEndpoint_Start, -1),
    ] {
        deadline.check().ok()?;
        let moved = range
            .MoveEndpointByUnit(endpoint, TextUnit_Character, direction)
            .ok()?;
        if moved == 0 {
            continue;
        }
        if let Some(rect) = first_text_rect(uia, &range) {
            return Some(rect);
        }
        range
            .MoveEndpointByUnit(endpoint, TextUnit_Character, -moved)
            .ok()?;
    }
    None
}

unsafe fn first_text_rect(uia: &IUIAutomation, range: &IUIAutomationTextRange) -> Option<RECT> {
    let array = range.GetBoundingRectangles().ok()?;
    if array.is_null() {
        return None;
    }
    let mut rects = std::ptr::null_mut();
    let count = uia.SafeArrayToRectNativeArray(array, &mut rects);
    let _ = SafeArrayDestroy(array);
    if rects.is_null() {
        return None;
    }
    let first = count.ok().filter(|&count| count > 0).map(|_| *rects);
    CoTaskMemFree(Some(rects.cast()));
    first
}
