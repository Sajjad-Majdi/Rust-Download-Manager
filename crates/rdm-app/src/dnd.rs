//! A link dragged from a browser (or any app) onto the main window: a glass drop panel shows, and the dropped links
//! go into the omnibox's add card. OLE drag and drop, as in Rust Taskbar's dnd.rs.

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::core::{Ref, implement, w};

thread_local! {
    static TARGETS: RefCell<Vec<IDropTarget>> = const { RefCell::new(Vec::new()) };
}

const CF_UNICODETEXT: u16 = 13;

fn url_format() -> u16 {
    unsafe { windows::Win32::System::DataExchange::RegisterClipboardFormatW(w!("UniformResourceLocatorW")) as u16 }
}

fn text_of(data: &IDataObject) -> Option<String> {
    for cf in [url_format(), CF_UNICODETEXT] {
        let fmt = FORMATETC { cfFormat: cf, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        unsafe {
            let Ok(mut med) = data.GetData(&fmt) else { continue };
            let g = med.u.hGlobal;
            let p = GlobalLock(g) as *const u16;
            let mut out = None;
            if !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 && n < 64 * 1024 {
                    n += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                let _ = GlobalUnlock(g);
            }
            ReleaseStgMedium(&mut med);
            if out.is_some() {
                return out;
            }
        }
    }
    None
}

/// The main window takes dropped links.
pub fn register(h: HWND) {
    let t: IDropTarget = Target { ok: Cell::new(false) }.into();
    if unsafe { RegisterDragDrop(h, &t) }.is_ok() {
        TARGETS.with(|v| v.borrow_mut().push(t));
    }
}

#[implement(IDropTarget)]
struct Target {
    ok: Cell<bool>,
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<'_, IDataObject>, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        let ok = data.as_ref().and_then(text_of).is_some_and(|t| crate::win::drop_accepts(&t));
        self.ok.set(ok);
        if ok {
            crate::win::on_drop(None, true);
        }
        if !effect.is_null() {
            unsafe { *effect = if ok { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        }
        Ok(())
    }
    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        if !effect.is_null() {
            unsafe { *effect = if self.ok.get() { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        }
        Ok(())
    }
    fn DragLeave(&self) -> windows::core::Result<()> {
        crate::win::on_drop(None, false);
        Ok(())
    }
    fn Drop(&self, data: Ref<'_, IDataObject>, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        let text = data.as_ref().and_then(text_of);
        crate::win::on_drop(text, false);
        if !effect.is_null() {
            unsafe { *effect = if self.ok.get() { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        }
        Ok(())
    }
}
