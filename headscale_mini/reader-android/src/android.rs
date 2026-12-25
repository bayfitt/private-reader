//! Small, synchronous JNI boundary. Only background Reader jobs call requestNative.
use super::transport::{self, Transport};
use anyhow::{Context, Result};
use jni::{
    JNIEnv,
    objects::{JByteArray, JClass, JString},
    sys::{JNI_TRUE, jboolean, jbyteArray, jlong, jstring},
};
use std::{
    path::Path,
    ptr::null_mut,
    sync::{Mutex, OnceLock},
};
use tokio::runtime::Runtime;
use zeroize::Zeroizing;

static SLOT: Mutex<Option<Transport>> = Mutex::new(None);
// UI status must never wait on a transport lock held by an onion handshake.
static SERIAL: Mutex<String> = Mutex::new(String::new());
fn refresh_serial(slot: Option<&Transport>) {
    let mut saved = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let public = transport::enrollment::serial(slot);
    if *saved != public {
        *saved = public.to_owned();
    }
}
static RUNTIME: OnceLock<Runtime> = OnceLock::new();
fn runtime() -> Result<&'static Runtime> {
    if let Some(rt) = RUNTIME.get() {
        return Ok(rt);
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(4 * 1024 * 1024)
        .enable_all()
        .thread_name("reader-wire")
        .build()?;
    let _ = RUNTIME.set(rt);
    RUNTIME.get().context("runtime initialization")
}

fn with_transport<T: Send + 'static>(
    request: impl FnOnce(&Runtime, &mut Option<Transport>) -> Result<T> + Send + 'static,
) -> Result<T> {
    let rt = runtime()?;
    // Poll WireGuard and Arti on a Rust-owned stack. In an unoptimized lab
    // build, the nested dial futures can exhaust the Android JNI caller.
    rt.block_on(rt.spawn_blocking(move || {
        let mut slot = SLOT
            .lock()
            .map_err(|_| anyhow::anyhow!("Reader unavailable"))?;
        let result = request(rt, &mut slot);
        refresh_serial(slot.as_ref());
        result
    }))?
}

fn exception(env: &mut JNIEnv<'_>, message: &str) {
    if !env.exception_check().unwrap_or(true) {
        let _ = env.throw_new("java/io/IOException", message);
    }
}
fn text(env: &mut JNIEnv<'_>, value: &str) -> jstring {
    match env.new_string(value) {
        Ok(x) => x.into_raw(),
        Err(_) => {
            exception(env, "Unable to return Reader status");
            null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_configureNative(
    mut env: JNIEnv,
    _class: JClass,
    directory: JString,
    bundle: JString,
    explicit: jboolean,
) -> jstring {
    let result = (|| -> Result<String> {
        let directory: String = env.get_string(&directory)?.into();
        let input: Zeroizing<String> = Zeroizing::new(env.get_string(&bundle)?.into());
        if explicit == JNI_TRUE {
            return with_transport(move |rt, slot| {
                rt.block_on(transport::enrollment::enroll(
                    slot,
                    Path::new(&directory),
                    &input,
                ))
            });
        }
        let mut slot = SLOT
            .lock()
            .map_err(|_| anyhow::anyhow!("Reader unavailable"))?;
        let result = transport::enrollment::open(&mut slot, Path::new(&directory), &input);
        refresh_serial(slot.as_ref());
        result
    })();
    match result {
        Ok(hub) => text(&mut env, &hub),
        Err(error) => {
            let reason = if error
                .chain()
                .any(|e| e.to_string() == "This one-time invite has been used or rejected.")
            {
                "One-time invitation already used or rejected"
            } else if error.to_string() == "expired invitation" {
                "Reader invitation expired"
            } else if error.to_string() == "connection unavailable" {
                "Connection unavailable. Retry with the same invitation."
            } else {
                "Invalid Reader invitation or private profile"
            };
            exception(&mut env, reason);
            null_mut()
        }
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_installRoutesNative(
    env: JNIEnv,
    _class: JClass,
    config: JByteArray,
) -> jboolean {
    let accepted = (|| -> Result<()> {
        let length = env.get_array_length(&config)?;
        anyhow::ensure!((69..=control_proto::MAX_FRAME as i32).contains(&length));
        let signed = env.convert_byte_array(config)?;
        let slot = SLOT.lock().map_err(|_| anyhow::anyhow!("Reader unavailable"))?;
        slot.as_ref().context("Pair the Reader first")?.install_routes(&signed)
    })().is_ok();
    if accepted { JNI_TRUE } else { jni::sys::JNI_FALSE }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_requestNative(
    mut env: JNIEnv,
    _class: JClass,
    hub: JString,
    target: JString,
    prefetch_id: jlong,
) -> jbyteArray {
    let result = (|| -> Result<Vec<u8>> {
        let hub: String = env.get_string(&hub)?.into();
        let target: String = env.get_string(&target)?.into();
        with_transport(move |rt, slot| {
            let transport = slot.as_mut().context("Pair the Reader first")?;
            if prefetch_id > 0 {
                rt.block_on(transport.prefetch(&hub, &target, prefetch_id as u64))
            } else {
                rt.block_on(transport.request(&hub, &target))
            }
        })
    })();
    match result {
        Ok(bytes) => match env.byte_array_from_slice(&bytes) {
            Ok(out) => out.into_raw(),
            Err(_) => {
                exception(&mut env, "Unable to return library response");
                null_mut()
            }
        },
        Err(_) => {
            let status = if prefetch_id > 0 {
                "Prefetch deferred until the passage is requested".to_owned()
            } else {
                transport::status()
            };
            exception(&mut env, &status);
            null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_cancelPrefetchNative(
    _env: JNIEnv,
    _class: JClass,
    prefetch_id: jlong,
) {
    if prefetch_id > 0 {
        transport::cancel_prefetch(prefetch_id as u64);
    }
}

/// The only authenticated JSON POST exposed to Java is the bounded print
/// renderer. Its HTTP response retains status and media type so Java can use
/// local rendering whenever the worker is unavailable or rejects a request.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_requestNativePost(
    mut env: JNIEnv,
    _class: JClass,
    hub: JString,
    body: JByteArray,
) -> jbyteArray {
    let result = (|| -> Result<Vec<u8>> {
        let hub: String = env.get_string(&hub)?.into();
        let length = env.get_array_length(&body)?;
        anyhow::ensure!(
            (1..=20 * 1024).contains(&length),
            "invalid render request size"
        );
        let body = env.convert_byte_array(body)?;
        with_transport(move |rt, slot| {
            let transport = slot.as_mut().context("Pair the Reader first")?;
            rt.block_on(transport.post_json(&hub, "/api/print/v1/render", &body))
        })
    })();
    match result {
        Ok(bytes) => match env.byte_array_from_slice(&bytes) {
            Ok(out) => out.into_raw(),
            Err(_) => {
                exception(&mut env, "Unable to return render response");
                null_mut()
            }
        },
        Err(_) => {
            exception(&mut env, &transport::status());
            null_mut()
        }
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_bodyProgressNative(
    _env: JNIEnv,
    _class: JClass,
) -> jni::sys::jlong {
    super::tcp::body_progress() as jni::sys::jlong
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_statusNative(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    text(&mut env, &transport::status())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_enrollmentNative(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    text(&mut env, &transport::enrollment_status())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_enrolledSerialNative(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    text(&mut env, &serial)
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_trafficNative(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    text(&mut env, &transport::traffic_summary())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_diagnosticsNative(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    text(&mut env, &transport::diagnostics())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_bayfitt_reader_gpu_WireReaderAccess_networkChangeNative(
    _env: JNIEnv,
    _class: JClass,
) {
    transport::network_change()
}
