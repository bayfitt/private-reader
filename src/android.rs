use crate::*;
use jni::{
    objects::{JByteArray, JClass, JIntArray, JObject, JString},
    sys::{jboolean, jfloat, jint, jintArray, jlong, jstring},
    JNIEnv,
};
use serde_json::{json, Value};
use std::{
    ptr,
    sync::{
        mpsc::{self, Sender, SyncSender},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
#[cfg(target_os = "android")]
use std::ffi::c_void;
#[cfg(target_os = "android")]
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
#[cfg_attr(test, allow(dead_code))]
struct Window(usize);
impl Drop for Window {
    fn drop(&mut self) {
        #[cfg(target_os = "android")]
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
        #[cfg(target_os = "android")]
        let egl = unsafe { gpu::Egl::create(Some(window.0 as _), w, h) }?;
        #[cfg(not(target_os = "android"))]
        let egl = unsafe { gpu::Egl::create(None, w, h) }?;
        let gpu = gpu::Gpu::new()?;
        #[cfg(all(target_os = "android", not(all(feature = "emulator-gles", target_arch = "x86_64"))))]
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
    render: render_log::Telemetry,
    visible: Vec<VisibleVerse>,
}
impl Shared {
    fn publish_visible(&mut self, rows:&[VisibleVerse], same_mesh:bool) {
        // Update accessibility bounds on every presentation. A retained page
        // has immutable text until the visible rows or their content change.
        if same_mesh && self.visible.len()==rows.len() &&
            self.visible.iter().zip(rows).all(|(a,b)|a.index==b.index && a.reference==b.reference && a.paired==b.paired) {
            for (current,row) in self.visible.iter_mut().zip(rows) {
                current.top=row.top;
                current.bottom=row.bottom;
            }
        } else {
            self.visible.clear();
            self.visible.extend_from_slice(rows);
        }
    }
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
    PreviewType(f32,f32),
    Style(usize, bool, f32),
    Configure(usize, usize, [bool; 3], u8, usize, bool, f32, f32),
    Reading(reading::Options),
    Commentary(u32,Vec<u8>),
    EmbeddedNotes(bool),
    DismissFootnote,
    Magnify(f32,f32,f32),
    Pan(f32,f32),
    TapAt(f32,f32),
    Resize(i32, i32, bool),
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
// A stateless Runnable notifies the current foreground Activity. Neither the
// VM nor the render worker holds a global reference to an Activity or View.
static WATCH: OnceLock<(jni::JavaVM, jni::objects::GlobalRef)> = OnceLock::new();

fn notify_reader() {
    let Some((vm, callback)) = WATCH.get() else { return };
    if let Ok(mut env) = vm.attach_current_thread_as_daemon() {
        if env.call_method(callback.as_obj(), "run", "()V", &[]).is_err() {
            let _ = env.exception_clear();
        }
    }
}

struct Batch<'a> {
    state: &'a Mutex<Shared>,
    notify: bool,
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        // Finish every path including detach, failed loads and swap errors.
        self.state.lock().unwrap_or_else(|p| p.into_inner()).render.idle();
        if self.notify { notify_reader(); }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn reader_worker_swaps_on_change_and_stays_idle_without_exposing_text() {
    if std::env::var_os("EGL_PLATFORM").is_none() { return; }
    let _lock=retained::EGL_TEST.lock().unwrap();
    fn barrier() -> String {
        // This command returns after all previously queued commands have
        // been consumed. The second one ensures the last swap has finished.
        for _ in 0..2 {
            let (tx, rx) = mpsc::sync_channel(1);
            send(Cmd::CopySelection(tx));
            rx.recv_timeout(Duration::from_secs(40)).expect("reader worker stalled");
        }
        let state = runtime().shared.lock().unwrap();
        assert_eq!(state.info["state"], "ready", "{}",state.render.report());
        state.render.report()
    }
    fn frames(report: &str) -> usize {
        report.split_once("Frames swapped=").unwrap().1.split_whitespace().next()
            .unwrap().parse().unwrap()
    }
    let chapter = parse_chapter(include_bytes!("../tests/fixtures/proverbs-21.json"),
        entry("Proverbs",21).unwrap()).unwrap();
    send(Cmd::Attach(Window(0),412,780,1.,18.));
    send(Cmd::Begin(101));
    send(Cmd::Load(101,chapter,17,now_ms(),4.,20.));
    let ready = barrier();
    assert!(frames(&ready) > 0);
    assert!(ready.contains("412x780"));
    assert!(!ready.contains("Proverbs"));
    assert!(!ready.contains("body_sha256"));
    assert!(ready.contains("errors=0"));
    for _ in 0..30 {
        send(Cmd::Resize(412,780,false));
        send(Cmd::Viewport(0.,false));
        send(Cmd::Reading(reading::Options::default()));
    }
    assert_eq!(frames(&ready),frames(&barrier()));
    send(Cmd::Resize(412,780,true));
    let rotated=barrier();
    assert!(frames(&rotated)>frames(&ready));
    send(Cmd::Scroll(156.));
    let scrolled = barrier();
    assert!(frames(&scrolled)>frames(&ready));
    send(Cmd::PreviewType(21.,320.));
    let preview=barrier();
    assert!(preview.contains("text size commits=0"));
    assert!(!preview.contains("Glyph mesh reuses=0 "));
    send(Cmd::ResizeType(21.,320.));
    let settled=barrier();
    assert!(settled.contains("text size commits=1"));
    thread::sleep(Duration::from_millis(450));
    let idle=runtime().shared.lock().unwrap().render.report();
    assert_eq!(frames(&settled), frames(&idle));
    eprintln!("{idle}");
    let (tx,rx)=mpsc::sync_channel(1);
    send(Cmd::Detach(tx));
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(runtime().shared.lock().unwrap().render.report().contains("attached=false"));
}

impl Cmd {
    fn reason(&self) -> &'static str {
        match self {
            Self::Attach(..) | Self::Detach(..) => "surface",
            Self::Load(..) | Self::Begin(..) | Self::Close(..) => "passage",
            Self::Adjacent(..) => "adjacent",
            Self::Commentary(..) | Self::EmbeddedNotes(..) => "commentary",
            Self::Resize(..) | Self::Viewport(..) => "viewport",
            Self::Reading(..) | Self::Configure(..) | Self::Style(..) | Self::ResizeType(..) => "style",
            Self::PreviewType(..) => "pinch",
            Self::Scroll(..) | Self::Seek(..) => "scroll",
            Self::Error(..) => "load failure",
            _ => "interaction",
        }
    }
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(||{let(tx,rx)=mpsc::channel();let shared=Arc::new(Mutex::new(Shared{info:json!({"state":"initializing","backend":"Rust EGL / OpenGL ES 3","presented_frame_measured":false}),..Default::default()}));let state=shared.clone();thread::Builder::new().name("rust-gpu-reader".into()).spawn(move||{
 let fonts_start=Instant::now();
 state.lock().unwrap().render.phase("initializing fonts");
 let fonts=match Fonts::load(){
  Ok(f)=>f,
  Err(e)=>{let mut st=state.lock().unwrap();st.render.fail("font setup failed");st.info=json!({"state":"error","error":e});drop(st);notify_reader();return}
 };
 let font_init_ms=fonts_start.elapsed().as_secs_f64()*1000.;
 state.lock().unwrap().render.fonts(font_init_ms);
 let mut surface:Option<Surface>=None;let mut reader:Option<Reader>=None;let mut pending:Option<(Chapter,u32)>=None;
 let(mut w,mut h,mut density,mut size)=(0,0,1.,18.);let(mut face,mut trope)=(0,true);let(mut hebrew_font,mut english_font,mut columns,mut theme)=(DEFAULT_HEBREW_FONT,1,[true;3],0);let mut epoch=0;let mut body_ms=0.;let mut first=false;let(mut inset_top,mut immersive)=(0.,false);
 let mut options_dirty=false;let mut reading_options=reading::Options::default();let mut embedded_notes=true;
 let mut parse_ms=0.;let mut request_ms=0.;
 let mut page=retained::Retained::default();
 while let Ok(first_cmd)=rx.recv(){let mut commands=vec![first_cmd];while let Ok(c)=rx.try_recv(){commands.push(c);if commands.len()>128{break}}
  let mut redraw=false;
  let count=commands.len();
  let mut compact:Vec<Cmd>=Vec::new();
  for cmd in commands {match (&cmd,compact.last_mut()) {
    (Cmd::Configure(..),Some(last @ Cmd::Configure(..)))=>*last=cmd,
    (Cmd::ResizeType(..),Some(last @ Cmd::ResizeType(..)))=>*last=cmd,
    (Cmd::PreviewType(..),Some(last @ Cmd::PreviewType(..)))=>*last=cmd,
    (Cmd::ResizeType(..),Some(last @ Cmd::PreviewType(..)))=>*last=cmd,
    (Cmd::Scroll(d),Some(Cmd::Scroll(previous)))=>*previous+=d,
    (Cmd::Seek(..),Some(last @ Cmd::Seek(..)))=>*last=cmd,
    (Cmd::Selection(handle,..),Some(last @ Cmd::Selection(1..=2,..))) if matches!(handle,1..=2)=>*last=cmd,
    _=>compact.push(cmd),
  }}
  let reason=compact.last().map(Cmd::reason).unwrap_or("other");
  state.lock().unwrap().render.batch(count,compact.len(),reason);
  let mut batch=Batch{state:&state,notify:false};
  for command in compact{
   if !matches!(&command, Cmd::Scroll(..)|Cmd::Seek(..)|Cmd::PreviewType(..)|Cmd::CopySelection(..)) {
    page.invalidate();
   }
   if matches!(&command, Cmd::Attach(..)|Cmd::Detach(..)|Cmd::Begin(..)|Cmd::Load(..)|Cmd::Close(..)|Cmd::Configure(..)|Cmd::Style(..)|Cmd::ResizeType(..)) {
    redraw |= page.settle();
   }
   match command{
   Cmd::Attach(window,width,height,d,px)=>{surface=None;w=width;h=height;density=d;size=px;
    match Surface::new(window,w,h){Ok(s)=>{let mut st=state.lock().unwrap();st.render.attach(&s.gpu.renderer,&s.gpu.version,s.gpu.timer_supported());st.info["renderer"]=json!(s.gpu.renderer);st.info["gl_version"]=json!(s.gpu.version);surface=Some(s);redraw=true},Err(e)=>{let mut st=state.lock().unwrap();st.render.detach();st.render.fail("EGL or GPU setup failed");batch.notify=true;st.info["state"]=json!("error");st.info["error"]=json!(e);}}
    if let Some(r)=reader.as_mut(){let c=Layout{width:w as f32,height:h as f32,size,density,face,trope,hebrew_font,english_font,columns,theme};if let Err(e)=r.reflow(c,&fonts){state.lock().unwrap().info["error"]=json!(e)}}
   },
   Cmd::Detach(ack)=>{surface=None;state.lock().unwrap().render.detach();let _=ack.send(());},
   Cmd::Begin(id)=>{epoch=id;reader=None;pending=None;first=false;body_ms=0.;let mut st=state.lock().unwrap();let renderer=st.info["renderer"].clone();let version=st.info["gl_version"].clone();st.info=json!({"state":"requesting","generation":id,"renderer":renderer,"gl_version":version,"font_init_ms":font_init_ms,"presented_frame_measured":false});st.render.phase("requesting");st.visible.clear();redraw=true},
   Cmd::Load(id,chapter,verse,body,parse,request)=>{if id==epoch{body_ms=body;parse_ms=parse;request_ms=request;let mut st=state.lock().unwrap();st.info["timing_origin"]=json!(if chapter.entry.file.is_empty(){"verified library packet"}else{"HTTP chapter body"});st.info["body_sha256"]=json!(chapter.body_sha256);st.info["book"]=json!(chapter.entry.book);st.info["chapter"]=json!(chapter.entry.chapter);st.info["edition"]=json!(chapter.entry.edition);st.info["verses"]=json!(chapter.verses.len());st.render.loading(request_ms,parse_ms);st.info["state"]=json!("planning");pending=Some((chapter,verse));first=false;redraw=true;}},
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
    st.render.phase("closed");st.visible.clear();redraw=true;
   },
   Cmd::PreviewType(px,anchor)=>{
    if reader.is_some(){page.preview(px,anchor);redraw=true;}
   },
   Cmd::ResizeType(px,anchor)=>{
    state.lock().unwrap().render.type_commit();
    size=px.clamp(8.,180.);
    if let Some(r)=reader.as_mut(){
     let mut layout=r.layout;layout.size=size;
     if let Err(e)=r.reflow_at(layout,&fonts,anchor){state.lock().unwrap().info["error"]=json!(e);}
     redraw=true;
    }
   },
   Cmd::Style(f,t,px)=>{face=f.min(1);trope=t;size=px.clamp(8.,180.);if let Some(s)=surface.as_mut(){s.gpu.clear_atlas()}if let Some(r)=reader.as_mut(){if let Err(e)=r.reflow(Layout{width:w as f32,height:h as f32,size,density,face,trope,hebrew_font,english_font,columns,theme},&fonts){state.lock().unwrap().info["error"]=json!(e)}}redraw=true},
   Cmd::Resize(width,height,force)=>{
    if w==width && h==height {
     redraw|=force;
     continue;
    }
    let width_changed=w!=width;
    w=width;h=height;
    if let Some(r)=reader.as_mut(){
     if width_changed {
      let mut c=r.layout;c.width=w as f32;c.height=h as f32;
      if let Err(e)=r.reflow(c,&fonts){state.lock().unwrap().info["error"]=json!(e);}
     }else{r.layout.height=h as f32;}
    }
    redraw=true;
   },
   Cmd::Viewport(top,hidden)=>{if inset_top==top && immersive==hidden {continue}inset_top=top;immersive=hidden;if let Some(r)=reader.as_mut(){r.viewport(top,hidden);}redraw=true},
   Cmd::Commentary(id,bytes)=>{if id==epoch {if let Some(r)=reader.as_mut(){match library::commentary(&r.chapter,&bytes){Ok(v)=>{let _=r.set_commentary(v,&fonts);redraw=true;},Err(e)=>{state.lock().unwrap().info["commentary_error"]=json!(e);}}}}},
   Cmd::EmbeddedNotes(show)=>{if show==embedded_notes{continue}embedded_notes=show;if let Some(r)=reader.as_mut(){let _=r.embedded_notes(show,&fonts);redraw=true;}},
   Cmd::Reading(options)=>{if options==reading_options{continue}options_dirty=true;reading_options=options;if let Some(r)=reader.as_mut(){r.reading_options=Some(reading_options.clone());redraw=true;}},
   Cmd::Magnify(f,x,y)=>{if let Some(r)=reader.as_mut(){if f==0.{r.magnification.reset()}else{r.magnify(f,x,y);}redraw=true}},
   Cmd::Pan(x,y)=>{if let Some(r)=reader.as_mut(){r.pan(x,y);redraw=true}},
   Cmd::TapAt(x,y)=>{if let Some(r)=reader.as_mut(){
    if !r.tap_footnote(x,y) && !r.dismiss_footnote() { r.tap_at(x,y);let _=r.toggle_commentary(&fonts); }
    redraw=true
   }},
   Cmd::DismissFootnote=>{if let Some(r)=reader.as_mut(){redraw|=r.dismiss_footnote();}},
   Cmd::Configure(hf,ef,cols,th,f,t,px,anchor)=>{
    hebrew_font=match hf { 0 | 4 => hf, _ => DEFAULT_HEBREW_FONT };
    english_font=if ef==5{5}else{1};
    columns=cols;theme=th.min(2);face=f.min(1);trope=t;size=px.clamp(8.,180.);
    if let Some(r)=reader.as_mut(){
     let layout=Layout{width:w as f32,height:h as f32,size,density,face,trope,hebrew_font,english_font,columns,theme};
     if !options_dirty && r.layout==layout {continue}
     options_dirty=false;
     if let Err(e)=r.reflow_at(layout,&fonts,anchor){
      state.lock().unwrap().info["error"]=json!(e);
     }
    }
    redraw=true
   },
   Cmd::Scroll(dy)=>{if let Some(r)=reader.as_mut(){let before=r.scroll;r.move_scroll(dy);redraw|=before!=r.scroll}},
   Cmd::Seek(at)=>{if let Some(r)=reader.as_mut(){let before=r.scroll;r.seek_scroll(at);redraw|=before!=r.scroll}},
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
   Cmd::Error(id,error)=>{if id==epoch{reader=None;pending=None;let mut st=state.lock().unwrap();st.info["state"]=json!("error");st.info["error"]=json!(error);st.render.fail("passage unavailable");st.visible.clear();redraw=true}}
  }}
  batch.notify|=redraw;
  if !redraw||surface.is_none()||w<1||h<1{continue}
  let plan_start=Instant::now();
  if let Some((chapter,verse))=pending.take(){options_dirty=false;match Reader::new_reading(chapter,verse,Layout{width:w as f32,height:h as f32,size,density,face,trope,hebrew_font,english_font,columns,theme},reading_options.clone(),&fonts){Ok(mut r)=>{r.inset_top=inset_top;r.immersive=immersive;r.layout.columns=columns;let _=r.embedded_notes(embedded_notes,&fonts);reader=Some(r)},Err(e)=>{let mut st=state.lock().unwrap();st.render.fail("layout failed");st.info["state"]=json!("error");st.info["error"]=json!(e);}}}
  let scene=match reader.as_mut().map(|r|page.frame(r,&fonts)).transpose(){Ok(s)=>s.unwrap_or_else(||retained::Frame::Normal(Scene::default())),Err(e)=>{page.invalidate();let mut st=state.lock().unwrap();st.render.fail("scene failed");st.info["state"]=json!("error");st.info["error"]=json!(e);continue}};
  let plan_ms=plan_start.elapsed().as_secs_f64()*1000.;let draw_start=Instant::now();let s=surface.as_mut().unwrap();
  let mut reuse=false;
  let mut upload_mesh=false;
  let result=match &scene{
   retained::Frame::Normal(scene)=>s.gpu.draw(scene,&fonts,w,h),
   retained::Frame::Body{upload,motion}=>{
    match s.gpu.draw_page(upload.as_ref(),&fonts,w,h,*motion){
     Err(e) if e.starts_with("GPU atlas capacity reached")=>{
      // On small devices a complete band may not fit. Retry just the screen.
      page.invalidate();
      reader.as_mut().ok_or(e).and_then(|r|r.scene(&fonts)).and_then(|v|s.gpu.draw(&v,&fonts,w,h))
     }
     result=>{reuse=upload.is_none();upload_mesh=!reuse;result}
    }
   }
  };
  match result{Ok(vertices)=>{
   let submit_ms=now_ms();let cpu_draw_ms=draw_start.elapsed().as_secs_f64()*1000.;
   if let Err(e)=s.egl.swap(){page.invalidate();let mut st=state.lock().unwrap();st.render.fail("swap failed");st.info["state"]=json!("error");st.info["error"]=json!(e);continue}
   let swap_ms=now_ms();
   let sample=render_log::Frame {
       width:w,height:h,plan_ms,draw_ms:cpu_draw_ms,swap_ms:(swap_ms-submit_ms).max(0.),
       gpu_ns:s.gpu.take_gpu_ns(),vertices,entries:s.gpu.atlas.entries.len(),
       uploaded:s.gpu.upload_bytes(),resets:s.gpu.atlas_resets()
   };
   let mut st=state.lock().unwrap();
   st.render.frame(sample);
   st.render.mesh(reuse,upload_mesh);
   if let Some(r)=reader.as_ref(){
    st.render.phase(if r.visible_errors()>0{"partial"}else{"ready"});
    st.info["reading_options"]=json!(r.reading_options);st.info["magnification"]=json!(r.magnification.scale);if let Some(d)=&r.document {st.info["chapter_widths"]=json!(d.widths);st.info["shared_baseline"]=json!(d.baseline);}
    st.info["scroll"]=json!(r.scroll);st.info["window"]=json!(r.window_status());st.info["layout_notices"]=json!(r.visible_notices());
    st.info["scroll_progress"]=json!(r.scroll_progress());
    st.info["selection_handles"]=json!(r.selection_handles());
    st.info["embedded_notes"]=json!(r.chapter.verses.iter().any(|v|!v.embedded_notes.is_empty()));
    st.info["footnote"]=json!(r.footnote().map(|n|(&n.number,&n.text)));
    st.info["state"]=json!(if r.visible_errors()>0{"partial"}else{"ready"});st.info["selected"]=json!(r.current_reference());st.info["english_edition"]=json!(r.chapter.verses[r.selected].english_edition);st.info.as_object_mut().unwrap().remove("error");st.info["visible"]=json!(r.visible.iter().map(|v|&v.reference).collect::<Vec<_>>());st.info["unpaired_visible"]=json!(r.visible_errors());st.info["mode"]=json!(if trope{if face==0{"trope-sans"}else{"trope-serif"}}else{"regular"});st.info["parse_ms"]=json!(parse_ms);st.info["plan_ms"]=json!(plan_ms);st.info["atlas_and_draw_cpu_ms"]=json!(cpu_draw_ms);st.info["glyph_vertices"]=json!(vertices);st.info["atlas_entries"]=json!(s.gpu.atlas.entries.len());st.info["font_digests"]=json!(fonts.0.iter().map(|f|(&f.id,&f.hash)).collect::<HashMap<_,_>>());st.info["request_to_body_ms"]=json!(request_ms);
    if !first&&body_ms>0.&&r.selected_fully_visible(){st.info["first_plan_ms"]=json!(plan_ms);st.info["first_atlas_and_draw_cpu_ms"]=json!(cpu_draw_ms);st.info["first_gl_submit_after_body_ms"]=json!(submit_ms-body_ms);st.info["first_swap_return_after_body_ms"]=json!(swap_ms-body_ms);first=true;}
    st.publish_visible(&r.visible,reuse);
   }
  },Err(e)=>{page.invalidate();let mut st=state.lock().unwrap();st.render.fail("draw failed");st.info["state"]=json!("error");st.info["error"]=json!(e);}}
 }
 }).expect("render thread");Runtime{tx,shared}})
}
fn send(cmd: Cmd) {
    let r = runtime();
    if r.tx.send(cmd).is_err() {
        let mut s = r.shared.lock().unwrap();
        s.info["state"] = json!("error");
        s.info["error"] = json!("Rust render worker stopped");
        s.render.fail("worker stopped");
        drop(s);
        notify_reader();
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
#[cfg(target_os="android")]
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
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativePreviewType(
    _: JNIEnv, _: JClass, size: jfloat, anchor: jfloat,
) {
    if size.is_finite() && anchor.is_finite() {
        send(Cmd::PreviewType(size,anchor));
    }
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
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeWatch(
    env: JNIEnv, _: JClass, callback: JObject,
) {
    if let (Ok(vm), Ok(reference)) = (env.get_java_vm(), env.new_global_ref(callback)) {
        let _ = WATCH.set((vm,reference));
    }
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeRenderLog(
    env: JNIEnv, _: JClass,
) -> jstring {
    let text = match RUNTIME.get() {
        Some(r) => r.shared.lock().unwrap_or_else(|p| p.into_inner()).render.report(),
        None => "GPU / native reader\n  Worker not started\n".to_owned(),
    };
    string(&env, text)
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
    force: jboolean,
) {
    if w > 0 && h > 0 {
        send(Cmd::Resize(w, h, force != 0));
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
pub extern "system" fn Java_com_bayfitt_reader_gpu_MainActivity_nativeAppearanceTracks(
    mut env: JNIEnv, _: JClass, profile: JString, axes: jint, samples: JIntArray,
) -> jintArray {
    let mut sample_temperatures = [0; appearance::TRACK_SAMPLES];
    let read = || -> Option<jintArray> {
        let text: String = env.get_string(&profile).ok()?.into();
        let profile = serde_json::from_str::<appearance::Profile>(&text).ok()?;
        if env.get_array_length(&samples).ok()? as usize != sample_temperatures.len() {
            return None;
        }
        env.get_int_array_region(&samples, 0, &mut sample_temperatures).ok()?;
        let tracks = profile.color_tracks(axes as u8, &sample_temperatures.map(|value| value.max(0) as u32));
        let pixels = tracks.as_flattened();
        let array = env.new_int_array(pixels.len() as i32).ok()?;
        env.set_int_array_region(&array, 0, pixels).ok()?;
        Some(array.into_raw())
    };
    let mut read = read;
    read().unwrap_or(ptr::null_mut())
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
            hebrew_font: if hebrew == 1 { 0 } else { DEFAULT_HEBREW_FONT },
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
