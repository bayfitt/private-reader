use crate::print::{Settings, Snapshot};
use crate::*;
use jni::{
    objects::{JByteArray, JClass, JString},
    sys::{jint, jlong, jstring},
    JNIEnv,
};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};
struct Job {
    root: PathBuf,
    cancel: AtomicBool,
    sources: Mutex<Vec<PathBuf>>,
    snapshots: Mutex<HashMap<u64, Snapshot>>,
    remote_sources: Mutex<Vec<print::remote::SourceRef>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
static JOBS: OnceLock<Mutex<HashMap<u64, Arc<Job>>>> = OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(1);
static FONTS: OnceLock<std::result::Result<Fonts, String>> = OnceLock::new();
fn fonts() -> Result<&'static Fonts> {
    FONTS
        .get_or_init(Fonts::load)
        .as_ref()
        .map_err(Clone::clone)
}
fn jobs() -> &'static Mutex<HashMap<u64, Arc<Job>>> {
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}
fn job(n: jlong) -> Result<Arc<Job>> {
    jobs()
        .lock()
        .unwrap()
        .get(&(n as u64))
        .cloned()
        .ok_or("Print job closed".into())
}
fn text(env: &mut JNIEnv, s: &JString) -> Result<String> {
    env.get_string(s).map(Into::into).map_err(|e| e.to_string())
}
fn reply(env: &JNIEnv, result: Result<serde_json::Value>) -> jstring {
    let v = match result {
        Ok(v) => v,
        Err(e) => serde_json::json!({"error":e}),
    };
    env.new_string(v.to_string())
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}
fn add_source(j:&Job,c:Chapter,from:jint,to:jint)->Result<serde_json::Value>{
    if j.cancel.load(Ordering::Relaxed){return Err("Canceled".into());}
    let end=if to==0 {c.verses.len()} else {to as usize};
    if from<1 || end<from as usize || end>c.verses.len(){return Err("Paragraph range outside verified section".into());}
    let vv=&c.verses[from as usize-1..end];let mut paths=j.sources.lock().unwrap();
    if paths.len()>=4096{return Err("Print job exceeds 4096 sections; choose a smaller range".into());}
    let path=j.root.join(format!("chapter-{}.json",paths.len()));
    fs::write(&path,serde_json::to_vec(vv).unwrap()).map_err(|e|e.to_string())?;paths.push(path);
    Ok(serde_json::json!({"ok":true,"verses":vv.len()}))
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_addLibrary(
    env:JNIEnv,_:JClass,id:jlong,packet:JByteArray,from:jint,to:jint,
)->jstring {
    let r=(||{let j=job(id)?;if j.cancel.load(Ordering::Relaxed){return Err("Canceled".into());}
        if env.get_array_length(&packet).map_err(|_|"Invalid source packet")? as usize>library::MAX_LIBRARY_BODY{return Err("Source packet too large".into());}
        let bytes=env.convert_byte_array(packet).map_err(|_|"Invalid source packet")?;
        add_source(&j,library::parse_packet(&bytes)?,from,to)
    })();reply(&env,r)
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_addRemoteSection(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    metadata: JString,
    section: jint,
    from: jint,
    to: jint,
    he: JString,
    en: JString,
) -> jstring {
    let result = (|| {
        let job = job(id)?;
        if job.cancel.load(Ordering::Relaxed) {
            return Err("Canceled".into());
        }
        if section < 0 || from < 1 || to < 0 {
            return Err("Invalid remote print section or paragraph range".into());
        }
        let metadata = text(&mut env, &metadata)?;
        let he = text(&mut env, &he)?;
        let en = text(&mut env, &en)?;
        let source = print::remote::source_from_metadata_json(
            &metadata,
            section as usize,
            (!he.is_empty()).then_some(he.as_str()),
            (!en.is_empty()).then_some(en.as_str()),
            from as u32,
            to as u32,
        )?;
        let mut sources = job.remote_sources.lock().unwrap();
        if sources.len() >= print::remote::MAX_SECTIONS {
            return Err("Remote print exceeds the section limit; use local printing".into());
        }
        sources.push(source);
        Ok(serde_json::json!({"ok":true}))
    })();
    reply(&env, result)
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_remoteRequest(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    settings: JString,
    mode: JString,
    pages: JString,
) -> jstring {
    let result = (|| {
        let job = job(id)?;
        if job.cancel.load(Ordering::Relaxed) {
            return Err("Canceled".into());
        }
        let settings: Settings = serde_json::from_str(&text(&mut env, &settings)?)
            .map_err(|_| "Invalid print settings")?;
        let mode = serde_json::from_value(serde_json::Value::String(text(&mut env, &mode)?))
            .map_err(|_| "Invalid remote print mode")?;
        let pages: Option<Vec<usize>> = serde_json::from_str(&text(&mut env, &pages)?)
            .map_err(|_| "Invalid selected page list")?;
        let sources = job.remote_sources.lock().unwrap().clone();
        let bytes = print::remote::encode_request(mode, settings, sources, pages)?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    })();
    reply(&env, result)
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_remoteResponse(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    response: JByteArray,
    mode: JString,
    pdf_name: JString,
) -> jstring {
    let result = (|| {
        let job = job(id)?;
        if job.cancel.load(Ordering::Relaxed) {
            return Err("Canceled".into());
        }
        let bytes = env.convert_byte_array(response).map_err(|_| "Invalid remote print response")?;
        let mode: print::remote::Mode = serde_json::from_value(
            serde_json::Value::String(text(&mut env, &mode)?),
        ).map_err(|_| "Invalid remote print response mode")?;
        match print::remote::parse_http_response(&bytes, mode)? {
            print::remote::RenderResponse::Metadata(metadata) => {
                if !text(&mut env, &pdf_name)?.is_empty() {
                    return Err("Metadata response cannot contain a PDF name".into());
                }
                serde_json::to_value(metadata).map_err(|e| e.to_string())
            }
            print::remote::RenderResponse::Pdf(body) => {
                let name = text(&mut env, &pdf_name)?;
                if name.is_empty() || name.len() > 96 || name == "." || name == ".."
                    || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
                {
                    return Err("Invalid remote PDF file name".into());
                }
                let path = job.root.join(name);
                fs::write(&path, &body).map_err(|e| e.to_string())?;
                Ok(serde_json::json!({"kind":"pdf","bytes":body.len()}))
            }
        }
    })();
    reply(&env, result)
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_create(
    mut env: JNIEnv,
    _: JClass,
    path: JString,
) -> jlong {
    let Ok(root) = text(&mut env, &path) else {
        return 0;
    };
    let root = PathBuf::from(root);
    if fs::create_dir_all(&root).is_err() {
        return 0;
    }
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    jobs().lock().unwrap().insert(
        n,
        Arc::new(Job {
            root,
            cancel: AtomicBool::new(false),
            sources: Mutex::new(vec![]),
            snapshots: Mutex::new(HashMap::new()),
            remote_sources: Mutex::new(vec![]),
        }),
    );
    n as jlong
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_add(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    body: JByteArray,
    book: JString,
    ch: jint,
    from: jint,
    to: jint,
) -> jstring {
    let r = (|| {
        let j = job(id)?;
        if j.cancel.load(Ordering::Relaxed) {
            return Err("Canceled".into());
        }
        let book = text(&mut env, &book)?;
        let b = env.convert_byte_array(body).map_err(|e| e.to_string())?;
        let c = parse_chapter(&b, entry(&book, ch as u32)?)?;
        add_source(&j,c,from,to)
    })();
    reply(&env, r)
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_build(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    settings: JString,
) -> jstring {
    let r = (|| {
        let j = job(id)?;
        let s: Settings =
            serde_json::from_str(&text(&mut env, &settings)?).map_err(|e| e.to_string())?;
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let sources = j.sources.lock().unwrap().clone();
        let snapshot = print::paginate(
            &sources,
            s,
            &j.root.join(format!("snapshot-{n}")),
            fonts()?,
            &j.cancel,
        )?;
        let pages = snapshot.pages;
        let notices = snapshot.notices.clone();
        let (w, h) = snapshot.settings.dimensions();
        j.snapshots.lock().unwrap().insert(n, snapshot);
        Ok(
            serde_json::json!({"ok":true,"snapshot":n,"pages":pages,"width":w,"height":h,"notices":notices}),
        )
    })();
    reply(&env, r)
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_pdf(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    snap: jlong,
    numbers: JString,
    path: JString,
) -> jstring {
    let r = (|| {
        let j = job(id)?;
        let ns: Vec<usize> =
            serde_json::from_str(&text(&mut env, &numbers)?).map_err(|e| e.to_string())?;
        let path = text(&mut env, &path)?;
        let snapshot = j
            .snapshots
            .lock()
            .unwrap()
            .get(&(snap as u64))
            .cloned()
            .ok_or("Snapshot closed")?;
        let bytes = print::pdf(&snapshot, &ns, fonts()?, &j.cancel)?;
        fs::write(path, &bytes).map_err(|e| e.to_string())?;
        Ok(serde_json::json!({"ok":true,"bytes":bytes.len(),"sha256":digest(&bytes)}))
    })();
    reply(&env, r)
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_cancel(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) {
    if let Ok(j) = job(id) {
        j.cancel.store(true, Ordering::Relaxed);
    }
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_reset(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) {
    if let Ok(j) = job(id) {
        j.cancel.store(false, Ordering::Relaxed);
    }
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_release(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) {
    if let Some(j) = jobs().lock().unwrap().remove(&(id as u64)) {
        j.cancel.store(true, Ordering::Relaxed);
    }
}
/// Called only after the platform has completed the previous layout/write
/// callback, so immutable snapshots in active use are never removed.
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_PrintBridge_dropSnapshot(
    _: JNIEnv,
    _: JClass,
    id: jlong,
    snapshot: jlong,
) {
    if let Ok(j) = job(id) {
        if let Some(s) = j.snapshots.lock().unwrap().remove(&(snapshot as u64)) {
            let _ = fs::remove_dir_all(s.directory);
        }
    }
}
