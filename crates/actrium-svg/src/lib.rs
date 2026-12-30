//! Static SVG rendering for Actrium. UI frameworks own presentation only.
#[cfg(target_os = "android")]
mod android;
#[cfg(any(test, target_os = "ios"))]
mod labels;
mod raster;
#[cfg(test)]
mod tests;
mod worker;

use std::ffi::c_void;

const MAX_BYTES: usize = 1024 * 1024;
fn valid_request(len: usize, width: u32, height: u32, align: u8) -> bool {
    (1..=MAX_BYTES).contains(&len)
        && (1..=8192).contains(&width)
        && (1..=8192).contains(&height)
        && width * height <= 4 * 1024 * 1024
        && align < 3
}

type Completion = extern "C" fn(*mut c_void, *const u8, usize);

/// # Safety
/// `xml` must be readable through this call. On success `context` and `callback`
/// must remain valid for one callback from the worker, even after cancellation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn actrium_svg_submit(
    xml: *const u8,
    len: usize,
    width: u32,
    height: u32,
    align: u8,
    context: *mut c_void,
    callback: Option<Completion>,
) -> u64 {
    let Some(done) = callback else { return 0 };
    if xml.is_null() || !valid_request(len, width, height, align) {
        return 0;
    }
    // SAFETY: The caller provides a readable buffer. submit copies the string.
    let bytes = unsafe { std::slice::from_raw_parts(xml, len) };
    let Ok(source) = std::str::from_utf8(bytes) else {
        return 0;
    };
    let address = context as usize;
    worker::submit(
        source,
        width,
        height,
        align,
        Box::new(move |pixels| {
            let (p, n) = pixels.map_or((std::ptr::null(), 0), |p| (p.as_ptr(), p.len()));
            done(address as *mut c_void, p, n)
        }),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn actrium_svg_cancel(ticket: u64) {
    worker::cancel(ticket);
}
