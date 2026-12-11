use crate::*;
use jni::{
    objects::{JByteArray, JClass, JObject, JString},
    sys::{jboolean, jfloat, jint, jintArray, jlong, jstring},
    JNIEnv,
};
use serde_json::{json, Value};
use std::{
    ffi::c_void,
    ptr,
    sync::{
        mpsc::{self, Sender, SyncSender},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(
        env: *mut jni::sys::JNIEnv,
        surface: jni::sys::jobject,
    ) -> *mut c_void;
    fn ANativeWindow_release(w: *mut c_void);
}
#[repr(C)]
struct Timespec {
    sec: i64,
    nsec: i64,
}
unsafe extern "C" {
    fn clock_gettime(clock: i32, t: *mut Timespec) -> i32;
}
fn now_ms() -> f64 {
    let mut t = Timespec { sec: 0, nsec: 0 };
    unsafe { clock_gettime(7, &mut t) };
    t.sec as f64 * 1000. + t.nsec as f64 / 1_000_000.
}
struct Window(usize);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe { ANativeWindow_release(self.0 as _) }
    }
}
struct Surface {
    gpu: gpu::Gpu,
    egl: gpu::Egl,
    _window: Window,
}
impl Surface {
    fn new(window: Window, w: i32, h: i32) -> Result<Self> {
        let egl = unsafe { gpu::Egl::create(Some(window.0 as _), w, h) }?;
        let gpu = gpu::Gpu::new()?;
        #[cfg(not(all(feature = "emulator-gles", target_arch = "x86_64")))]
        {
            let renderer = gpu.renderer.to_lowercase();
            if ["llvmpipe", "softpipe", "swiftshader", "software"]
                .iter()
                .any(|s| renderer.contains(s))
            {
                return Err("Software GLES driver rejected: hardware GPU required".into());
            }
        }
        Ok(Self {
            gpu,
            egl,
            _window: window,
        })
    }
}
#[derive(Default)]
struct Shared {
    info: Value,
    copy: [String; 3],
    visible: Vec<VisibleVerse>,
}
struct Runtime {
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
}
enum Cmd {
    Attach(Window, i32, i32, f32, f32),
    Detach(SyncSender<()>),
    Begin(u32),
    Load(u32, Chapter, u32, f64, f64, f64),
    Adjacent(u32, Chapter, u32, bool),
    Close(u32),
    ResizeType(f32,f32),
    Style(usize, bool, f32),
    Configure(usize, usize, [bool; 3], u8, usize, bool, f32, f32),
    Reading(reading::Options),
    Commentary(u32,Vec<u8>),
    EmbeddedNotes(bool),
    DismissFootnote,
    Magnify(f32,f32,f32),
    Pan(f32,f32),
    TapAt(f32,f32),
    Resize(i32, i32),
    Viewport(f32, bool),
    Scroll(f32),
    Seek(f32),
    Selection(i32, f32, f32),
    CopySelection(SyncSender<String>),
    Tap(f32),
    Select(usize),
    Copy(Option<usize>, u32, SyncSender<String>),
    Error(u32, String),
}
static RUNTIME: OnceLock<Runtime> = OnceLock::new();
fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(||{let(tx,rx)=mpsc::channel();let shared=Arc::new(Mutex::new(Shared{info:json!({"state":"initializing","backend":"Rust EGL / OpenGL ES 3","presented_frame_measured":false}),..Default::default()}));let state=shared.clone();thread::Builder::new().name("rust-gpu-reader".into()).spawn(move||{
 let fonts_start=Instant::now();
 let fonts=match Fonts::load(){
  Ok(f)=>f,
  Err(e)=>{state.lock().unwrap().info=json!({"state":"error","error":e});return}
 };
 let font_init_ms=fonts_start.elapsed().as_secs_f64()*1000.;
 let mut surface:Option<Surface>=None;let mut reader:Option<Reader>=None;let mut pending:Option<(Chapter,u32)>=None;
 let(mut w,mut h,mut density,mut size)=(0,0,1.,18.);let(mut face,mut trope)=(0,true);let(mut hebrew_font,mut english_font,mut columns,mut theme)=(0,1,[true;3],0);let mut epoch=0;let mut body_ms=0.;let mut first=false;let(mut inset_top,mut immersive)=(0.,false);
 let mut reading_options=reading::Options::default();let mut embedded_notes=true;
 let mut parse_ms=0.;let mut request_ms=0.;
 while let Ok(first_cmd)=rx.recv(){let mut commands=vec![first_cmd];while let Ok(c)=rx.try_recv(){commands.push(c);if commands.len()>128{break}}
  let mut redraw=false;
  let mut compact:Vec<Cmd>=Vec::new();
  for cmd in commands {match (&cmd,compact.last_mut()) {
    (Cmd::Configure(..),Some(last @ Cmd::Configure(..)))=>*last=cmd,
    (Cmd::ResizeType(..),Some(last @ Cmd::ResizeType(..)))=>*last=cmd,
    (Cmd::Scroll(d),Some(Cmd::Scroll(previous)))=>*previous+=d,
    (Cmd::Seek(..),Some(last @ Cmd::Seek(..)))=>*last=cmd,
    (Cmd::Selection(handle,..),Some(last @ Cmd::Selection(1..=2,..))) if matches!(handle,1..=2)=>*last=cmd,
    _=>compact.push(cmd),
  }}
  for command in compact{match command{
   Cmd::Attach(window,width,height,d,px)=>{surface=None;w=width;h=height;density=d;size=px;
    match Surface::new(window,w,h){Ok(s)=>{let mut st=state.lock().unwrap();st.info["renderer"]=json!(s.gpu.renderer);st.info["gl_version"]=json!(s.gpu.version);surface=Some(s);redraw=true},Err(e)=>{let mut st=state.lock().unwrap();st.info["state"]=json!("error");st.info["error"]=json!(e);}}
    if let Some(r)=reader.as_mut(){let c=Layout{width:w as f32,height:h as f32,size,density,face,trope,hebrew_font,english_font,columns,theme};if let Err(e)=r.reflow(c,&fonts){state.lock().unwrap().info["error"]=json!(e)}}
   },
   Cmd::Detach(ack)=>{surface=None;let _=ack.send(());},
   Cmd::Begin(id)=>{epoch=id;reader=None;pending=None;first=false;body_ms=0.;let mut st=state.lock().unwrap();let renderer=st.info["renderer"].clone();let version=st.info["gl_version"].clone();st.info=json!({"state":"requesting","generation":id,"renderer":renderer,"gl_version":version,"font_init_ms":font_init_ms,"presented_frame_measured":false});st.copy=Default::default();st.visible.clear();redraw=true},
   Cmd::Load(id,chapter,verse,body,parse,request)=>{if id==epoch{body_ms=body;parse_ms=parse;request_ms=request;let mut st=state.lock().unwrap();st.info["timing_origin"]=json!(if chapter.entry.file.is_empty(){"verified library packet"}else{"HTTP chapter body"});st.info["body_sha256"]=json!(chapter.body_sha256);st.info["book"]=json!(chapter.entry.book);st.info["chapter"]=json!(chapter.entry.chapter);st.info["edition"]=json!(chapter.entry.edition);st.info["verses"]=json!(chapter.verses.len());st.info["state"]=json!("planning");pending=Some((chapter,verse));first=false;redraw=true;}},
   Cmd::Adjacent(generation,chapter,section,prepend)=>{
    if generation==epoch {
     if let Some(r)=reader.as_mut() {
      match r.extend_reading(chapter,section,prepend,&fonts) {
       Ok(added)=>{state.lock().unwrap().info["adjacent"]=json!({"section":section,"added":added});redraw|=added;}
       Err(e)=>{state.lock().unwrap().info["adjacent"]=json!({"section":section,"error":e});}
      }
     }
    }
   },
   Cmd::Close(generation)=>{
    epoch=generation;reader=None;pending=None;first=false;body_ms=0.;
    if let Some(s)=surface.as_mut(){s.gpu.clear_atlas();}
    let mut st=state.lock().unwrap();
    st.info=json!({"state":"closed","generation":generation});
    st.copy=Default::default();st.visible.clear();redraw=true;
   },
   Cmd::ResizeType(px,anchor)=>{
    size=px.clamp(8.,180.);
    if let Some(r)=reader.as_mut(){
     let mut layout=r.layout;layout.size=size;
     if let Err(e)=r.reflow_at(layout,&fonts,anchor){state.lock().unwrap().info["error"]=json!(e);}
     redraw=true;
    }
   },
   Cmd::Style(f,t,px)=>{face=f.min(1);trope=t;size=px.clamp(8.,180.);if let Some(s)=surface.as_mut(){s.gpu.clear_atlas()}if let Some(r)=reader.as_mut(){if let Err(e)=r.reflow(Layout{width:w as f32,height:h as f32,size,density,face,trope,hebrew_font,english_font,columns,theme},&fonts){state.lock().unwrap().info["error"]=json!(e)}}redraw=true},
   Cmd::Resize(width,height)=>{let width_changed=w!=width;w=width;h=height;if let Some(r)=reader.as_mut(){if width_changed {let mut c=r.layout;c.width=w as f32;c.height=h as f32;let _=r.reflow(c,&fonts);}else{r.layout.height=h as f32;}}redraw=true},
   Cmd::Viewport(top,hidden)=>{inset_top=top;immersive=hidden;if let Some(r)=reader.as_mut(){r.viewport(top,hidden);}redraw=true},
   Cmd::Commentary(id,bytes)=>{if id==epoch {if let Some(r)=reader.as_mut(){match library::commentary(&r.chapter,&bytes){Ok(v)=>{let _=r.set_commentary(v,&fonts);redraw=true;},Err(e)=>{state.lock().unwrap().info["commentary_error"]=json!(e);}}}}},
   Cmd::EmbeddedNotes(show)=>{embedded_notes=show;if let Some(r)=reader.as_mut(){let _=r.embedded_notes(show,&fonts);redraw=true;}},
   Cmd::Reading(options)=>{reading_options=options;if let Some(r)=reader.as_mut(){r.reading_options=Some(reading_options.clone());redraw=true;}},
   Cmd::Magnify(f,x,y)=>{if let Some(r)=reader.as_mut(){if f==0.{r.magnification.reset()}else{r.magnify(f,x,y);}redraw=true}},
   Cmd::Pan(x,y)=>{if let Some(r)=reader.as_mut(){r.pan(x,y);redraw=true}},
   Cmd::TapAt(x,y)=>{if let Some(r)=reader.as_mut(){
    if !r.tap_footnote(x,y) && !r.dismiss_footnote() { r.tap_at(x,y);let _=r.toggle_commentary(&fonts); }
    redraw=true
   }},
   Cmd::DismissFootnote=>{if let Some(r)=reader.as_mut(){redraw|=r.dismiss_footnote();}},
   Cmd::Configure(hf,ef,cols,th,f,t,px,anchor)=>{
    hebrew_font=if hf==6{6}else if hf==4{4}else{0};
    english_font=if ef==5{5}else{1};
    columns=cols;theme=th.min(2);face=f.min(1);trope=t;size=px.clamp(8.,180.);
    if let Some(r)=reader.as_mut(){
     if let Err(e)=r.reflow_at(Layout{width:w as f32,height:h as f32,size,density,face,trope,hebrew_font,english_font,columns,theme},&fonts,anchor){
      state.lock().unwrap().info["error"]=json!(e);
     }
    }
    redraw=true
   },
   Cmd::Scroll(dy)=>{if let Some(r)=reader.as_mut(){r.move_scroll(dy);redraw=true}},
   Cmd::Seek(at)=>{if let Some(r)=reader.as_mut(){r.seek_scroll(at);redraw=true}},
   Cmd::Selection(handle,x,y)=>{if let Some(r)=reader.as_mut(){
    match handle {
     0=>{r.select_verse_at(x,y);},
     1|2=>r.extend_selection_at(handle==2,x,y),
     _=>r.clear_selection(),
    }
    redraw=true;
   }},
   Cmd::CopySelection(reply)=>{let _=reply.send(reader.as_ref().map_or_else(String::new,Reader::copy_selection));},
   Cmd::Tap(y)=>{if let Some(r)=reader.as_mut(){r.tap(y);redraw=true}},
   Cmd::Select(index)=>{if let Some(r)=reader.as_mut(){if index<r.chapter.verses.len(){r.selected=index;redraw=true}}},
   Cmd::Copy(index,track,reply)=>{let value=if let Some(r)=reader.as_mut(){if let Some(i)=index{if i<r.chapter.verses.len(){r.selected=i;redraw=true}}r.copy(track)}else{String::new()};let _=reply.send(value);},
   Cmd::Error(id,error)=>{if id==epoch{reader=None;pending=None;let mut st=state.lock().unwrap();st.info["state"]=json!("error");st.info["error"]=json!(error);st.copy=Default::default();st.visible.clear();redraw=true}}
  }}
  if !redraw||surface.is_none()||w<1||h<1{continue}
  let plan_start=Instant::now();
  if let Some((chapter,verse))=pending.take(){match Reader::new_reading(chapter,verse,Layout{width:w as f32,height:h as f32,size,density,face,trope,hebrew_font,english_font,columns,theme},reading_options.clone(),&fonts){Ok(mut r)=>{r.inset_top=inset_top;r.immersive=immersive;r.layout.columns=columns;let _=r.embedded_notes(embedded_notes,&fonts);reader=Some(r)},Err(e)=>{let mut st=state.lock().unwrap();st.info["state"]=json!("error");st.info["error"]=json!(e);}}}
  let scene=match reader.as_mut().map(|r|r.scene(&fonts)).transpose(){Ok(s)=>s.unwrap_or_default(),Err(e)=>{let mut st=state.lock().unwrap();st.info["state"]=json!("error");st.info["error"]=json!(e);continue}};
  let plan_ms=plan_start.elapsed().as_secs_f64()*1000.;let draw_start=Instant::now();let s=surface.as_mut().unwrap();
  match s.gpu.draw(&scene,&fonts,w,h){Ok(vertices)=>{
   let submit_ms=now_ms();let cpu_draw_ms=draw_start.elapsed().as_secs_f64()*1000.;
   if let Err(e)=s.egl.swap(){let mut st=state.lock().unwrap();st.info["state"]=json!("error");st.info["error"]=json!(e);continue}
   let swap_ms=now_ms();let mut st=state.lock().unwrap();
   if let Some(r)=reader.as_ref(){
    st.info["reading_options"]=json!(r.reading_options);st.info["magnification"]=json!(r.magnification.scale);if let Some(d)=&r.document {st.info["chapter_widths"]=json!(d.widths);st.info["shared_baseline"]=json!(d.baseline);}
    st.info["scroll"]=json!(r.scroll);st.info["window"]=json!(r.window_status());st.info["layout_notices"]=json!(r.visible_notices());
    st.info["scroll_progress"]=json!(r.scroll_progress());
    st.info["selection_handles"]=json!(r.selection_handles());
    st.info["embedded_notes"]=json!(r.chapter.verses.iter().any(|v|!v.embedded_notes.is_empty()));
    st.info["footnote"]=json!(r.footnote().map(|n|(&n.number,&n.text)));
    st.info["state"]=json!(if r.visible_errors()>0{"partial"}else{"ready"});st.info["selected"]=json!(r.current_reference());st.info["english_edition"]=json!(r.chapter.verses[r.selected].english_edition);st.info.as_object_mut().unwrap().remove("error");st.info["visible"]=json!(r.visible.iter().map(|v|&v.reference).collect::<Vec<_>>());st.info["unpaired_visible"]=json!(r.visible_errors());st.info["mode"]=json!(if trope{if face==0{"trope-sans"}else{"trope-serif"}}else{"regular"});st.info["parse_ms"]=json!(parse_ms);st.info["plan_ms"]=json!(plan_ms);st.info["atlas_and_draw_cpu_ms"]=json!(cpu_draw_ms);st.info["glyph_vertices"]=json!(vertices);st.info["atlas_entries"]=json!(s.gpu.atlas.entries.len());st.info["font_digests"]=json!(fonts.0.iter().map(|f|(&f.id,&f.hash)).collect::<HashMap<_,_>>());st.info["request_to_body_ms"]=json!(request_ms);
    if !first&&body_ms>0.&&r.selected_fully_visible(){st.info["first_plan_ms"]=json!(plan_ms);st.info["first_atlas_and_draw_cpu_ms"]=json!(cpu_draw_ms);st.info["first_gl_submit_after_body_ms"]=json!(submit_ms-body_ms);st.info["first_swap_return_after_body_ms"]=json!(swap_ms-body_ms);first=true;}
    st.copy=[r.copy(0),r.copy(1),r.copy(2)];st.visible=r.visible.clone();
   }
  },Err(e)=>{let mut st=state.lock().unwrap();st.info["state"]=json!("error");st.info["error"]=json!(e);}}
 }
 }).expect("render thread");Runtime{tx,shared}})
}
fn send(cmd: Cmd) {
    let r = runtime();
    if r.tx.send(cmd).is_err() {
        let mut s = r.shared.lock().unwrap();
        s.info["state"] = json!("error");
        s.info["error"] = json!("Rust render worker stopped")
    }
}
fn string(env: &JNIEnv, text: String) -> jstring {
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(ptr::null_mut())
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeCatalog(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    string(&env, serde_json::to_string(&catalog()).unwrap())
}
/// Server admission probe: the identical verified parser, without creating a runtime or publishing text.
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeVerifyServerChapter(
    mut env: JNIEnv, _: JClass, bytes: JByteArray, book: JString, chapter: jint,
) -> jstring {
    let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
        if chapter < 1 || env.get_array_length(&bytes).map_err(|_| "Invalid body")? as usize > MAX_BODY {
            return Err("Chapter response size rejected".into());
        }
        let b: String = env.get_string(&book).map_err(|_| "Book argument rejected")?.into();
        let body = env.convert_byte_array(&bytes).map_err(|_| "Body could not be read")?;
        parse_chapter(&body, entry(&b, chapter as u32)?)?;
        Ok(())
    }));
    let out = match attempt {
        Ok(Ok(())) => json!({"ok":true}),
        Ok(Err(e)) => json!({"ok":false,"error":format!("Unsupported reader catalog: {}. Use a compatible Private Reader replica.",e)}),
        Err(_) => json!({"ok":false,"error":"Reader catalog verification failed closed"}),
    };
    string(&env, out.to_string())
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeBegin(
    _: JNIEnv,
    _: JClass,
    id: jint,
) {
    send(Cmd::Begin(id as u32))
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeAttach(
    env: JNIEnv,
    _: JClass,
    surface: JObject,
    w: jint,
    h: jint,
    d: jfloat,
    px: jfloat,
) {
    if w <= 0 || h <= 0 || !d.is_finite() || d <= 0. || !px.is_finite() {
        return;
    }
    let p = unsafe { ANativeWindow_fromSurface(env.get_native_interface(), surface.as_raw()) };
    if !p.is_null() {
        send(Cmd::Attach(Window(p as usize), w, h, d, px))
    }
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeDetach(_: JNIEnv, _: JClass) {
    let (tx, rx) = mpsc::sync_channel(0);
    send(Cmd::Detach(tx));
    let _ = rx.recv_timeout(Duration::from_secs(2));
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeLoad(
    mut env: JNIEnv,
    _: JClass,
    bytes: JByteArray,
    book: JString,
    chapter: jint,
    verse: jint,
    id: jint,
    body_ms: jlong,
    request_ms: jlong,
) -> jstring {
    let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<String> {
        let b: String = env
            .get_string(&book)
            .map_err(|_| "Book argument rejected")?
            .into();
        if chapter < 1 || verse < 1 {
            return Err("Invalid chapter or verse".into());
        }
        if env.get_array_length(&bytes).map_err(|_| "Invalid body")? as usize > MAX_BODY {
            return Err("Chapter response too large".into());
        }
        let body = env
            .convert_byte_array(&bytes)
            .map_err(|_| "Body could not be read")?;
        let start = Instant::now();
        let c = parse_chapter(&body, entry(&b, chapter as u32)?)?;
        let parse_ms = start.elapsed().as_secs_f64() * 1000.;
        if verse as usize > c.verses.len() {
            return Err("Verse is outside the supported chapter".into());
        }
        send(Cmd::Load(
            id as u32,
            c,
            verse as u32,
            body_ms as f64,
            parse_ms,
            request_ms as f64,
        ));
        Ok(json!({"ok":true,"parse_ms":parse_ms,"bytes":body.len()}).to_string())
    }));
    let out = match attempt {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            send(Cmd::Error(id as u32, e.clone()));
            json!({"ok":false,"error":e}).to_string()
        }
        Err(_) => {
            send(Cmd::Error(id as u32, "Native parser failed closed".into()));
            json!({"ok":false,"error":"Native parser failed closed"}).to_string()
        }
    };
    string(&env, out)
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeViewport(_:JNIEnv,_:JClass,top:jfloat,hidden:jboolean) {
    if top.is_finite(){send(Cmd::Viewport(top.max(0.),hidden!=0));}
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeLoadLibrary(
    env:JNIEnv,_:JClass,bytes:JByteArray,verse:jint,id:jint,body_ms:jlong,request_ms:jlong,
)->jstring {
    let result=(||->Result<serde_json::Value>{
        if env.get_array_length(&bytes).map_err(|_|"Invalid source packet")? as usize>library::MAX_LIBRARY_BODY{return Err("Source packet too large".into());}
        let body=env.convert_byte_array(bytes).map_err(|_|"Invalid source packet")?;let start=Instant::now();
        let c=library::parse_packet(&body)?;
        if verse<1 || verse as usize>c.verses.len(){return Err("Source paragraph is outside this section".into());}
        send(Cmd::Load(id as u32,c,verse as u32,body_ms as f64,start.elapsed().as_secs_f64()*1000.,request_ms as f64));
        Ok(json!({"ok":true}))
    })();
    if let Err(e)=&result {send(Cmd::Error(id as u32,e.clone()));}
    string(&env,match result {Ok(v)=>v,Err(e)=>json!({"error":e})}.to_string())
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeExtend(
    mut env: JNIEnv<'_>, _: JClass<'_>, body: JByteArray<'_>, legacy: JString<'_>,
    section: jint, prepend: jboolean, generation: jint,
) -> jstring {
    let result=(||->Result<()>{
        if section<1{return Err("Invalid adjacent section".into());}
        let book:String=env.get_string(&legacy).map_err(|e|e.to_string())?.into();
        let bytes=env.convert_byte_array(body).map_err(|e|e.to_string())?;
        let chapter=if book.is_empty(){
            library::parse_packet(&bytes)?
        }else{
            parse_chapter(&bytes,entry(&book,section as u32)?)?
        };
        send(Cmd::Adjacent(generation as u32,chapter,section as u32,prepend!=0));
        Ok(())
    })();
    string(&env, match result {Ok(())=>json!({"queued":true}),Err(e)=>json!({"error":e})}.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeError(
    mut env: JNIEnv,
    _: JClass,
    id: jint,
    error: JString,
) {
    let text = env
        .get_string(&error)
        .map(|s| s.into())
        .unwrap_or_else(|_| "Network request failed".into());
    send(Cmd::Error(id as u32, text))
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeClose(
    _: JNIEnv, _: JClass, generation: jint,
) {
    send(Cmd::Close(generation as u32));
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeResizeType(
    _: JNIEnv, _: JClass, size: jfloat, anchor: jfloat,
) {
    if size.is_finite() && anchor.is_finite() {
        send(Cmd::ResizeType(size,anchor));
    }
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeStyle(
    _: JNIEnv,
    _: JClass,
    face: jint,
    trope: jboolean,
    size: jfloat,
) {
    if size.is_finite() {
        send(Cmd::Style(face.max(0) as usize, trope != 0, size))
    }
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeScroll(
    _: JNIEnv,
    _: JClass,
    dy: jfloat,
) {
    send(Cmd::Scroll(dy))
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeSeek(_: JNIEnv, _: JClass, fraction: jfloat) {
    if fraction.is_finite() { send(Cmd::Seek(fraction)); }
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeSelection(_: JNIEnv, _: JClass, handle: jint, x: jfloat, y: jfloat) {
    if x.is_finite() && y.is_finite() { send(Cmd::Selection(handle,x,y)); }
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeCopySelection(env: JNIEnv, _: JClass) -> jstring {
    let (tx, rx) = mpsc::sync_channel(1);
    send(Cmd::CopySelection(tx));
    string(&env, rx.recv_timeout(Duration::from_millis(750)).unwrap_or_default())
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeEmbeddedNotes(_: JNIEnv, _: JClass, show: jboolean) {
    send(Cmd::EmbeddedNotes(show != 0));
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeDismissFootnote(_: JNIEnv, _: JClass) {
    send(Cmd::DismissFootnote);
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeTap(
    _: JNIEnv,
    _: JClass,
    y: jfloat,
) {
    send(Cmd::Tap(y))
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeSelect(
    _: JNIEnv,
    _: JClass,
    index: jint,
) {
    if index >= 0 {
        send(Cmd::Select(index as usize))
    }
}
fn copy_ordered(index: Option<usize>, track: jint) -> String {
    if !(0..=3).contains(&track) {
        return String::new();
    }
    let (tx, rx) = mpsc::sync_channel(1);
    send(Cmd::Copy(index, track as u32, tx));
    rx.recv_timeout(Duration::from_millis(750))
        .unwrap_or_default()
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeCopy(
    env: JNIEnv,
    _: JClass,
    track: jint,
) -> jstring {
    string(&env, copy_ordered(None, track))
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeCopyAt(
    env: JNIEnv,
    _: JClass,
    index: jint,
    track: jint,
) -> jstring {
    string(
        &env,
        copy_ordered(
            if index >= 0 {
                Some(index as usize)
            } else {
                None
            },
            track,
        ),
    )
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeStats(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    string(&env, runtime().shared.lock().unwrap().info.to_string())
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeAccess(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    string(
        &env,
        serde_json::to_string(&runtime().shared.lock().unwrap().visible).unwrap(),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeConfigure(
    _: JNIEnv,
    _: JClass,
    hf: jint,
    ef: jint,
    mask: jint,
    theme: jint,
    face: jint,
    trope: jboolean,
    size: jfloat,
    anchor: jfloat,
) {
    if size.is_finite() && anchor.is_finite() && mask & 7 != 0 {
        send(Cmd::Configure(
            hf as usize,
            ef as usize,
            [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0],
            theme as u8,
            face as usize,
            trope != 0,
            size,
            anchor,
        ));
    }
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeResize(
    _: JNIEnv,
    _: JClass,
    w: jint,
    h: jint,
) {
    if w > 0 && h > 0 {
        send(Cmd::Resize(w, h));
    }
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeReading(mut env:JNIEnv,_:JClass,options:JString) {if let Ok(s)=env.get_string(&options){let s:String=s.into();if let Ok(o)=serde_json::from_str::<reading::Options>(&s){send(Cmd::Reading(o));}}}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativePalette(
    mut env: JNIEnv, _: JClass, profile: JString,
) -> jstring {
    let profile = env.get_string(&profile).ok().and_then(|text| {
        let text: String = text.into();
        serde_json::from_str::<appearance::Profile>(&text).ok()
    }).unwrap_or_default();
    string(&env, serde_json::to_string(&profile.palette()).unwrap_or_default())
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativePreview(
    mut env: JNIEnv, _: JClass, options: JString, width: jint, density: jfloat,
    hebrew: jint, english: jint, latin: jint, trope: jboolean, mask: jint,
) -> jintArray {
    static PREVIEW_FONTS: OnceLock<Result<Fonts>> = OnceLock::new();
    let build = || -> Option<jintArray> {
        let text: String = env.get_string(&options).ok()?.into();
        let options = serde_json::from_str::<reading::Options>(&text).ok()?;
        let fonts = PREVIEW_FONTS.get_or_init(Fonts::load).as_ref().ok()?;
        let layout = Layout {
            width: width.clamp(40, 1440) as f32, height: 540., size: density.clamp(1., 3.) * 15.,
            density: density.clamp(1., 3.), face: usize::from(latin == 1), trope: trope != 0,
            hebrew_font: if hebrew == 1 { 4 } else { 0 },
            english_font: if english == 1 { 5 } else { 1 },
            columns: std::array::from_fn(|i| mask & (1 << i) != 0), theme: 0,
        };
        let preview = reading::preview(layout, &options, fonts).ok()?;
        let pixels = env.new_int_array(preview.argb.len() as i32).ok()?;
        env.set_int_array_region(&pixels, 0, &preview.argb).ok()?;
        Some(pixels.into_raw())
    };
    let mut build = build;
    build().unwrap_or(ptr::null_mut())
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeMagnify(_:JNIEnv,_:JClass,f:jfloat,x:jfloat,y:jfloat){if f.is_finite()&&x.is_finite()&&y.is_finite(){send(Cmd::Magnify(f,x,y));}}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativePan(_:JNIEnv,_:JClass,x:jfloat,y:jfloat){if x.is_finite()&&y.is_finite(){send(Cmd::Pan(x,y));}}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeTapAt(_:JNIEnv,_:JClass,x:jfloat,y:jfloat){if x.is_finite()&&y.is_finite(){send(Cmd::TapAt(x,y));}}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeCommentary(env:JNIEnv,_:JClass,id:jint,bytes:JByteArray){if env.get_array_length(&bytes).unwrap_or(i32::MAX) as usize<=library::MAX_LIBRARY_BODY {if let Ok(b)=env.convert_byte_array(bytes){send(Cmd::Commentary(id as u32,b));}}}
