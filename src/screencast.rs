//! CEF Alloy's Wayland capture path requests monitors only. Widen that WebRTC request
//! at the GIO boundary, leaving permission checks, the picker, and capture to CEF and the portal.
//! See docs/research/2026-11-30-screen-capture-sources.md.

use gtk::gio::ffi as gio;
use gtk::glib::{Variant, VariantDict, ffi as glib, translate::*};
use std::ffi::{CStr, c_char, c_int};
use std::sync::OnceLock;

const MONITOR: u32 = 1;
const WINDOW: u32 = 2;

fn with_windows(params: &Variant, available: u32) -> Option<Variant> {
    if available & (MONITOR | WINDOW) != MONITOR | WINDOW || params.type_().as_str() != "(oa{sv})" {
        return None;
    }
    let options = VariantDict::new(Some(&params.child_value(1)));
    let token = options.lookup::<String>("handle_token").ok()??;
    let nonce = token.strip_prefix("webrtc")?;
    if nonce.is_empty()
        || !nonce.bytes().all(|b| b.is_ascii_digit())
        || options.lookup::<u32>("types").ok()? != Some(MONITOR)
    {
        return None;
    }
    options.insert("types", MONITOR | WINDOW);
    Some(Variant::tuple_from_iter([
        params.child_value(0),
        options.end(),
    ]))
}

type ProxyCall = unsafe extern "C" fn(
    *mut gio::GDBusProxy,
    *const c_char,
    *mut glib::GVariant,
    gio::GDBusCallFlags,
    c_int,
    *mut gio::GCancellable,
    gio::GAsyncReadyCallback,
    glib::gpointer,
);

// Exported from the executable (build.rs); no preload library or launcher changes needed.
// SAFETY: matches GIO's C ABI exactly. All pointers have GIO's original calling contract.
#[unsafe(no_mangle)]
unsafe extern "C" fn g_dbus_proxy_call(
    proxy: *mut gio::GDBusProxy,
    method: *const c_char,
    params: *mut glib::GVariant,
    flags: gio::GDBusCallFlags,
    timeout: c_int,
    cancellable: *mut gio::GCancellable,
    callback: gio::GAsyncReadyCallback,
    data: glib::gpointer,
) {
    static REAL: OnceLock<ProxyCall> = OnceLock::new();
    unsafe {
        let real = REAL.get_or_init(|| {
            let ptr = libc::dlsym(libc::RTLD_NEXT, c"g_dbus_proxy_call".as_ptr());
            if ptr.is_null() {
                // GIO is linked into Browsah. Do not call through a null pointer if that invariant fails.
                std::process::abort();
            }
            std::mem::transmute::<*mut libc::c_void, ProxyCall>(ptr)
        });
        let replacement = if !method.is_null()
            && CStr::from_ptr(method) == c"SelectSources"
            && !proxy.is_null()
            && !params.is_null()
            && matches_cstr(
                gio::g_dbus_proxy_get_name(proxy),
                c"org.freedesktop.portal.Desktop",
            )
            && matches_cstr(
                gio::g_dbus_proxy_get_object_path(proxy),
                c"/org/freedesktop/portal/desktop",
            )
            && matches_cstr(
                gio::g_dbus_proxy_get_interface_name(proxy),
                c"org.freedesktop.portal.ScreenCast",
            ) {
            let available: Option<Variant> = from_glib_full(gio::g_dbus_proxy_get_cached_property(
                proxy,
                c"AvailableSourceTypes".as_ptr(),
            ));
            available.and_then(|v| v.get::<u32>()).and_then(|mask| {
                let borrowed: Borrowed<Variant> = from_glib_borrow(params);
                with_windows(&borrowed, mask)
            })
        } else {
            None
        };
        let outgoing = if let Some(ref replacement) = replacement {
            // GIO would sink a floating original argument. Do the same when replacing it;
            // for a non-floating argument the ref/unref pair leaves the caller's reference alone.
            glib::g_variant_unref(glib::g_variant_ref_sink(params));
            replacement.to_glib_none().0
        } else {
            params
        };
        real(
            proxy,
            method,
            outgoing,
            flags,
            timeout,
            cancellable,
            callback,
            data,
        );
    }
}

unsafe fn matches_cstr(ptr: *const c_char, expected: &CStr) -> bool {
    !ptr.is_null() && unsafe { CStr::from_ptr(ptr) == expected }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::glib::variant::{ObjectPath, ToVariant};

    fn request(mask: u32, token: &str) -> Variant {
        let options = VariantDict::new(None);
        options.insert("types", mask);
        options.insert("handle_token", token);
        options.insert("multiple", false);
        options.insert("cursor_mode", 4u32);
        let session = ObjectPath::try_from("/org/freedesktop/portal/desktop/session/test").unwrap();
        Variant::tuple_from_iter([session.to_variant(), options.end()])
    }

    #[test]
    fn adds_windows_and_preserves_the_rest_of_the_request() {
        let original = request(MONITOR, "webrtc123");
        let updated = with_windows(&original, MONITOR | WINDOW | 4).unwrap();
        assert_eq!(updated.child_value(0), original.child_value(0));
        let options = VariantDict::new(Some(&updated.child_value(1)));
        assert_eq!(
            options.lookup::<u32>("types").unwrap(),
            Some(MONITOR | WINDOW)
        );
        assert_eq!(
            options.lookup::<String>("handle_token").unwrap().as_deref(),
            Some("webrtc123")
        );
        assert_eq!(options.lookup::<bool>("multiple").unwrap(), Some(false));
        assert_eq!(options.lookup::<u32>("cursor_mode").unwrap(), Some(4));
    }

    #[test]
    fn leaves_unsupported_and_unrelated_requests_alone() {
        assert!(with_windows(&request(MONITOR, "webrtc123"), MONITOR).is_none());
        assert!(with_windows(&request(WINDOW, "webrtc123"), MONITOR | WINDOW).is_none());
        assert!(with_windows(&request(MONITOR | WINDOW, "webrtc123"), MONITOR | WINDOW).is_none());
        assert!(with_windows(&request(MONITOR, "other123"), MONITOR | WINDOW).is_none());
        assert!(with_windows(&request(MONITOR, "webrtc"), MONITOR | WINDOW).is_none());
        assert!(with_windows(&"invalid".to_variant(), MONITOR | WINDOW).is_none());
    }
}
