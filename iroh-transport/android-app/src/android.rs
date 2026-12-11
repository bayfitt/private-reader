use crate::client::{self, Client};
use anyhow::{ensure, Context, Result};
use jni::objects::{GlobalRef, JClass, JString, JValue};
use jni::sys::{jboolean, jstring};
use jni::{JNIEnv, JavaVM};
use reader_shared::pairing::{manual_transport, Role};
use reader_shared::rendezvous::{normalize_relays, DEFAULT_RELAYS};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use tokio::runtime::{Builder, Handle};
use tokio::sync::oneshot;

struct Started {
    client: Arc<Client>,
    handle: Handle,
    stop: oneshot::Sender<()>,
}

static STARTED: Mutex<Option<Started>> = Mutex::new(None);
static ATTESTATION: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

fn launch(
    directory: PathBuf,
    code: &str,
    manual: &str,
    socket: &str,
    relays: Vec<String>,
    auto_enroll: bool,
) -> Result<String> {
    let server = Role::Server.decode(code)?;
    let manual = (!manual.is_empty())
        .then(|| manual_transport(manual))
        .transpose()?;
    let index = socket
        .strip_prefix('r')
        .and_then(|name| name.strip_suffix(".sock"));
    ensure!(
        index.is_some_and(|value| !value.is_empty()
            && value.len() <= 10
            && value.bytes().all(|byte| byte.is_ascii_digit())),
        "Invalid Reader socket name"
    );
    let mut slot = STARTED
        .lock()
        .map_err(|_| anyhow::anyhow!("Reader transport lock unavailable"))?;
    let (ready, wait) = mpsc::sync_channel::<Result<Started>>(0);
    let (stop, stopping) = oneshot::channel();
    let socket = directory.join(socket);
    thread::Builder::new()
        .name("Reader transport".into())
        .spawn(move || {
            let runtime = match Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = ready.send(Err(error.into()));
                    return;
                }
            };
            let handle = runtime.handle().clone();
            runtime.block_on(async move {
                let startup = async {
                    let client = Arc::new(
                        Client::start(&directory, server, manual, relays, auto_enroll).await?,
                    );
                    Ok::<_, anyhow::Error>((client, client::bind(&socket)?))
                }
                .await;
                match startup {
                    Ok((client, listener)) => {
                        if ready
                            .send(Ok(Started {
                                client: client.clone(),
                                handle,
                                stop,
                            }))
                            .is_ok()
                        {
                            tokio::select! {
                                _ = client::serve(listener, client.clone()) => (),
                                _ = stopping => (),
                            }
                            client.endpoint.close().await;
                        }
                        let _ = std::fs::remove_file(socket);
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                    }
                }
            });
        })?;
    let started = wait
        .recv_timeout(Duration::from_secs(8))
        .context("Reader transport startup timed out")??;
    let id = started.client.endpoint.id().to_string();
    if let Some(previous) = slot.replace(started) {
        let _ = previous.stop.send(());
    }
    Ok(id)
}

fn java_string(mut env: JNIEnv<'_>, result: Result<String>) -> jstring {
    match result.and_then(|value| Ok(env.new_string(value)?)) {
        Ok(value) => value.into_raw(),
        Err(error) => {
            if !env.exception_check().unwrap_or(true) {
                let _ = env.throw_new("java/io/IOException", error.to_string());
            }
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_IrohReaderAccess_startNative(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    directory: JString<'_>,
    code: JString<'_>,
    manual: JString<'_>,
    socket: JString<'_>,
    relays: JString<'_>,
    auto_enroll: jboolean,
) -> jstring {
    let result = (|| -> Result<String> {
        let directory: String = env.get_string(&directory)?.into();
        let code: String = env.get_string(&code)?.into();
        let manual: String = env.get_string(&manual)?.into();
        let socket: String = env.get_string(&socket)?.into();
        let relays: String = env.get_string(&relays)?.into();
        let relays = normalize_relays(relays.lines())?;
        if auto_enroll != jni::sys::JNI_FALSE && ATTESTATION.get().is_none() {
            let class = env.find_class("com/bayfitt/reader/gpu/ReaderEnrollment")?;
            let _ = ATTESTATION.set((env.get_java_vm()?, env.new_global_ref(class)?));
        }
        launch(
            PathBuf::from(directory),
            &code,
            &manual,
            &socket,
            relays,
            auto_enroll != jni::sys::JNI_FALSE,
        )
    })();
    java_string(env, result)
}

pub fn attest(challenge: [u8; 32]) -> Result<String> {
    let (jvm, class) = ATTESTATION
        .get()
        .context("Android attestation class unavailable")?;
    let mut env = jvm.attach_current_thread()?;
    let class: &JClass<'_> = class.as_obj().into();
    let result = (|| -> Result<String> {
        let input = env.byte_array_from_slice(&challenge)?;
        let json = env
            .call_static_method(
                class,
                "attest",
                "([B)Ljava/lang/String;",
                &[JValue::Object(input.as_ref())],
            )?
            .l()?;
        let json = JString::from(json);
        let value = env.get_string(&json)?;
        Ok(value.into())
    })();
    if env.exception_check().unwrap_or(false) {
        env.exception_clear()?;
    }
    result
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_IrohReaderAccess_normalizeRelaysNative(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    relays: JString<'_>,
    update_active: jni::sys::jboolean,
) -> jstring {
    let result = (|| -> Result<String> {
        let relays = if relays.is_null() {
            normalize_relays(DEFAULT_RELAYS.iter().copied())?
        } else {
            let text: String = env.get_string(&relays)?.into();
            normalize_relays(text.lines())?
        };
        let normalized = relays.join("\n");
        if update_active != jni::sys::JNI_FALSE {
            let slot = STARTED
                .lock()
                .map_err(|_| anyhow::anyhow!("Reader transport lock unavailable"))?;
            if let Some(started) = slot.as_ref() {
                started.client.set_relays(relays);
            }
        }
        Ok(normalized)
    })();
    java_string(env, result)
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_IrohReaderAccess_relayStatusNative(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jstring {
    let snapshot = STARTED
        .try_lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|started| started.client.relay_status()))
        .unwrap_or_default();
    java_string(env, Ok(snapshot))
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_IrohReaderAccess_deviceCodeNative(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    directory: JString<'_>,
) -> jstring {
    let result = (|| -> Result<String> {
        let directory: String = env.get_string(&directory)?.into();
        client::device_code(Path::new(&directory))
    })();
    java_string(env, result)
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_IrohReaderAccess_validateNative(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    code: JString<'_>,
    manual: JString<'_>,
) -> jstring {
    let result = (|| -> Result<String> {
        let code: String = env.get_string(&code)?.into();
        let manual: String = env.get_string(&manual)?.into();
        let server = Role::Server.decode(&code)?;
        if !manual.is_empty() {
            manual_transport(&manual)?;
        }
        Ok(Role::Server.encode(server))
    })();
    java_string(env, result)
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_IrohReaderAccess_networkChangeNative(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    if let Ok(slot) = STARTED.try_lock() {
        if let Some(started) = slot.as_ref() {
            let client = started.client.clone();
            started
                .handle
                .spawn(async move { client.endpoint.network_change().await });
        }
    }
}
