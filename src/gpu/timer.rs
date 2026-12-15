use super::egl::{eglGetProcAddress, glGetError, glGetIntegerv, glGetStringi};
use std::{
    ffi::CStr,
    mem::{size_of, transmute_copy},
    time::{Duration, Instant},
};

const GL_EXTENSIONS: u32 = 0x1f03;
const GL_NUM_EXTENSIONS: u32 = 0x821d;
const GL_GPU_DISJOINT_EXT: u32 = 0x8fbb;
const GL_TIME_ELAPSED_EXT: u32 = 0x88bf;
const GL_QUERY_RESULT_EXT: u32 = 0x8866;
const GL_QUERY_RESULT_AVAILABLE_EXT: u32 = 0x8867;

type GenQueries = unsafe extern "C" fn(i32, *mut u32);
type DeleteQueries = unsafe extern "C" fn(i32, *const u32);
type BeginQuery = unsafe extern "C" fn(u32, u32);
type EndQuery = unsafe extern "C" fn(u32);
type GetQueryObjectUiv = unsafe extern "C" fn(u32, u32, *mut u32);
type GetQueryObjectUi64v = unsafe extern "C" fn(u32, u32, *mut u64);

#[derive(Clone, Copy)]
struct Api {
    begin_query: BeginQuery,
    end_query: EndQuery,
    get_query_object_uiv: GetQueryObjectUiv,
    get_query_object_ui64v: GetQueryObjectUi64v,
}

pub(super) struct TimerQueries {
    api: Option<Api>,
    delete_queries: Option<DeleteQueries>,
    query: u32,
    recording: bool,
    in_flight: bool,
    last_start: Option<Instant>,
    latest_ns: Option<u64>,
}

impl TimerQueries {
    pub(super) fn new() -> Self {
        let extension_supported = unsafe { has_extension() };
        let extension_error = unsafe { glGetError() } != 0;
        if !extension_supported || extension_error {
            return Self::unsupported();
        }

        let Some(gen_queries) = (unsafe { load::<GenQueries>(c"glGenQueriesEXT") }) else {
            return Self::unsupported();
        };
        let Some(delete_queries) = (unsafe { load::<DeleteQueries>(c"glDeleteQueriesEXT") }) else {
            return Self::unsupported();
        };
        let Some(begin_query) = (unsafe { load::<BeginQuery>(c"glBeginQueryEXT") }) else {
            return Self::unsupported();
        };
        let Some(end_query) = (unsafe { load::<EndQuery>(c"glEndQueryEXT") }) else {
            return Self::unsupported();
        };
        let Some(get_query_object_uiv) =
            (unsafe { load::<GetQueryObjectUiv>(c"glGetQueryObjectuivEXT") })
        else {
            return Self::unsupported();
        };
        let Some(get_query_object_ui64v) =
            (unsafe { load::<GetQueryObjectUi64v>(c"glGetQueryObjectui64vEXT") })
        else {
            return Self::unsupported();
        };

        let mut query = 0;
        unsafe { gen_queries(1, &mut query) };
        let query_error = unsafe { glGetError() } != 0;
        if query == 0 || query_error {
            if query != 0 {
                unsafe { delete_queries(1, &query) };
                let _ = unsafe { glGetError() };
            }
            return Self::unsupported();
        }

        let api = Api {
            begin_query,
            end_query,
            get_query_object_uiv,
            get_query_object_ui64v,
        };
        Self {
            api: Some(api),
            delete_queries: Some(delete_queries),
            query,
            recording: false,
            in_flight: false,
            last_start: None,
            latest_ns: None,
        }
    }

    fn unsupported() -> Self {
        Self {
            api: None,
            delete_queries: None,
            query: 0,
            recording: false,
            in_flight: false,
            last_start: None,
            latest_ns: None,
        }
    }

    pub(super) fn supported(&self) -> bool {
        self.api.is_some()
    }

    pub(super) fn take_latest(&mut self) -> Option<u64> {
        self.latest_ns.take()
    }

    /// Called only from a draw. Availability is checked before reading a result.
    pub(super) fn poll_completed(&mut self) {
        if !self.in_flight {
            return;
        }
        let Some(api) = self.api else { return };

        let mut available = 0;
        unsafe {
            (api.get_query_object_uiv)(self.query, GL_QUERY_RESULT_AVAILABLE_EXT, &mut available)
        };
        if unsafe { glGetError() } != 0 {
            self.disable();
            return;
        }
        if available == 0 {
            return;
        }
        self.in_flight = false;

        let mut disjoint = 0;
        unsafe { glGetIntegerv(GL_GPU_DISJOINT_EXT, &mut disjoint) };
        if unsafe { glGetError() } != 0 {
            self.disable();
            return;
        }
        if disjoint != 0 {
            return;
        }

        let mut elapsed_ns = 0;
        unsafe { (api.get_query_object_ui64v)(self.query, GL_QUERY_RESULT_EXT, &mut elapsed_ns) };
        if unsafe { glGetError() } != 0 {
            self.disable();
            return;
        }
        self.latest_ns = Some(elapsed_ns);
    }

    /// Starts at most one sample per second. The caller invokes this after CPU
    /// vertex generation and only on a frame that it is already going to draw.
    pub(super) fn begin_if_due(&mut self, now: Instant) -> bool {
        if self.recording || self.in_flight {
            return false;
        }
        let due = self.last_start.map_or(true, |last| {
            now.duration_since(last) >= Duration::from_secs(1)
        });
        if !due {
            return false;
        }
        let Some(api) = self.api else { return false };

        unsafe { (api.begin_query)(GL_TIME_ELAPSED_EXT, self.query) };
        if unsafe { glGetError() } != 0 {
            self.disable();
            return false;
        }
        self.recording = true;
        self.last_start = Some(now);
        true
    }

    pub(super) fn end_sample(&mut self, started_this_frame: bool) {
        if !started_this_frame || !self.recording {
            return;
        }
        let Some(api) = self.api else {
            self.recording = false;
            return;
        };

        unsafe { (api.end_query)(GL_TIME_ELAPSED_EXT) };
        self.recording = false;
        if unsafe { glGetError() } != 0 {
            self.disable();
        } else {
            self.in_flight = true;
        }
    }

    fn disable(&mut self) {
        self.api = None;
        self.recording = false;
        self.in_flight = false;
    }
}

impl Drop for TimerQueries {
    fn drop(&mut self) {
        if self.query != 0 {
            if let Some(delete_queries) = self.delete_queries {
                unsafe { delete_queries(1, &self.query) };
                let _ = unsafe { glGetError() };
            }
        }
    }
}

unsafe fn has_extension() -> bool {
    let mut count = 0;
    unsafe { glGetIntegerv(GL_NUM_EXTENSIONS, &mut count) };
    if count <= 0 {
        return false;
    }
    (0..count as u32).any(|index| {
        let extension = unsafe { glGetStringi(GL_EXTENSIONS, index) };
        !extension.is_null()
            && unsafe { CStr::from_ptr(extension.cast()) }.to_bytes()
                == b"GL_EXT_disjoint_timer_query"
    })
}

unsafe fn load<T: Copy>(name: &CStr) -> Option<T> {
    if size_of::<T>() != size_of::<Option<unsafe extern "C" fn()>>() {
        return None;
    }
    let pointer = unsafe { eglGetProcAddress(name.as_ptr()) };
    pointer.map(|pointer| unsafe { transmute_copy(&pointer) })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn linux_pbuffer_query_smoke_is_nonblocking() {
        let Ok(_egl) = (unsafe { crate::gpu::Egl::create(None, 1, 1) }) else {
            return;
        };
        let mut timer = TimerQueries::new();
        if !timer.supported() {
            return;
        }

        let now = Instant::now();
        let started = timer.begin_if_due(now);
        assert!(started);
        unsafe {
            super::super::egl::glClearColor(0.1, 0.2, 0.3, 1.0);
            super::super::egl::glClear(0x4000);
        }
        timer.end_sample(started);
        assert!(timer.supported());
        assert!(timer.take_latest().is_none());
        assert!(!timer.begin_if_due(now + Duration::from_secs(1)));

        // Model a later changed frame: polling may find no result yet, then the
        // frame continues without waiting for the query.
        timer.poll_completed();
        assert!(timer.supported());
        unsafe {
            super::super::egl::glClearColor(0.3, 0.2, 0.1, 1.0);
            super::super::egl::glClear(0x4000);
        }
    }
}
