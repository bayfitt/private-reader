package com.bayfitt.reader.gpu;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.Dialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.animation.ValueAnimator;
import android.graphics.Rect;
import android.hardware.display.DisplayManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.text.InputType;
import android.view.ActionMode;
import android.view.Display;
import android.view.Menu;
import android.view.MenuItem;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.VelocityTracker;
import android.view.ViewConfiguration;
import android.view.Window;
import android.view.WindowManager;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityNodeProvider;
import android.widget.*;
import com.bayfitt.reader.gpu.ReaderMenu.Section;
import org.json.*;
import java.io.*;
import java.net.*;
import java.util.*;
import java.util.concurrent.*;

/** Platform bridge only. All source parsing, word pairing, shaping, row geometry,
 * font identity, glyph atlas and reader paint live in the ARM64 Rust library. */
public final class MainActivity extends Activity {
    private static volatile java.lang.ref.WeakReference<MainActivity> activeReader =
            new java.lang.ref.WeakReference<>(null);
    private static native void nativeWatch(Runnable changed);
    private static native String nativeRenderLog();
    static {
        System.loadLibrary("reader_gpu");
        nativeWatch(MainActivity::readerChanged);
    }

    private static void readerChanged(){
        MainActivity current=activeReader.get();
        if(current!=null)current.queueStatus();
    }
    private static native String nativeCatalog();
    private static native void nativeBegin(int generation);
    private static native void nativeClose(int generation);
    private static native void nativeResizeType(float size,float focusY);
    private static native void nativePreviewType(float size,float focusY);
    private static native void nativeAttach(Surface s,int width,int height,float density,float typePixels);
    private static native void nativeDetach();
    private static native String nativeLoad(byte[] body,String book,int chapter,int verse,int generation,long bodyReadyMs,long requestToBodyMs);
    private static native String nativeLoadLibrary(byte[] packet,int paragraph,int generation,long bodyReadyMs,long requestToBodyMs);
    private static native void nativeViewport(float top,boolean immersive);
    private static native String nativeExtend(byte[] body,String legacy,int section,boolean prepend,int generation);
    private static native void nativeError(int generation,String error);
    private static native void nativeResize(int width,int height,boolean force);
    private static native void nativeConfigure(int hebrew,int english,int mask,int theme,int face,boolean trope,float size,float anchor);
    private static native void nativeCommentary(int generation,byte[] snapshot);
    private static native void nativeReading(String options);
    static native String nativePalette(String profile);
    static native int[] nativeAppearanceTracks(String profile, int axes, int[] temperatures);
    static native int[] nativePreview(String options, int width, float density,
        int hebrew, int english, int latin, boolean trope, int mask);
    private static native void nativeEmbeddedNotes(boolean show);
    private static native void nativeDismissFootnote();
    private static native void nativeSeek(float fraction);
    private static native void nativeSelection(int handle,float x,float y);
    private static native String nativeCopySelection();
    private static native void nativeTapAt(float x,float y);
    private static native void nativeStyle(int face,boolean trope,float size);
    private static native void nativeScroll(float pixels);
    private static native void nativeTap(float y);
    private static native void nativeSelect(int index);
    private static native String nativeCopy(int track);
    private static native String nativeCopyAt(int index,int track);
    private static native String nativeStats();
    private static native String nativeAccess();

    private final Handler ui=new Handler(Looper.getMainLooper());
    private int displayRotation=-1;
    private boolean rotationNeedsRedraw;
    private Runnable stopWindowRotationObservation;
    private final Runnable redrawAfterRotation=this::redrawAfterRotationIfNeeded;
    private final DisplayManager.DisplayListener rotationListener=new DisplayManager.DisplayListener(){
        @Override public void onDisplayAdded(int displayId){}
        @Override public void onDisplayRemoved(int displayId){}
        @Override public void onDisplayChanged(int displayId){observeDisplayRotation();}
    };
    // Keep a new cache hit responsive while a canceled request unwinds. The
    // actual WireGuard tunnel is still serialized by WireReaderAccess.
    private final ExecutorService network=Executors.newFixedThreadPool(2);
    private final ExecutorService catalogNetwork=Executors.newSingleThreadExecutor();
    private ReaderConnectionStatus connectionStatus;
    private ConnectionDiagnosticsView startupConnection, advancedConnection;
    private WireReaderAccess readerAccess;
    private ReaderUpdates updates;
    private boolean labBuild;
    private Runnable refreshUpdates;
    private TextView connectionRouteStatus, enrollmentStatus;
    private ReaderAddressSettings addressSettings;
    private Dialog enrollmentDialog;
    private ReaderAddressSettings firstRunAccess;
    private boolean waitingForWire;
    private final ArrayList<JSONObject> catalog=new ArrayList<>();
    private final RequestScope requests=new RequestScope(),serverVerification=new RequestScope();
    private final ExecutorService serverChecks=Executors.newSingleThreadExecutor();

    private volatile boolean alive=true;
    private volatile boolean foreground;
    private final ReaderPower power=new ReaderPower();
    private final java.util.concurrent.atomic.AtomicBoolean statusQueued=new java.util.concurrent.atomic.AtomicBoolean();
    private final Runnable connectionRefresh=this::updateConnectionDiagnostics;
    private final Runnable retryPrefetch=this::queueStatus;
    private int currentAppearance=-1;
    private Spinner books,style;
    private int theme=0,columnMask=7;
    private LinearLayout root,commentaryPanel,printPanel;
    private ReaderMenu menuPane;
    private TextView serverStatus,detailsText;
    private Runnable finishStorageEdits=()->{};
    private boolean updatingEditions;
    private String displayedEditions="";
    private boolean menuShown,stylePosted;
    private boolean livePagePreview;
    private static final String[] TRACK_NAMES={"Hebrew","Transliteration","English"};
    private final float[] trackScales={1f,1f,1f};
    private final SeekBar[] trackSizeSliders=new SeekBar[3];
    private final TextView[] trackSizeLabels=new TextView[3];
    private ReadingPreview readingPreview;
    private AppPalette palette;
    private AppearanceSettings appearance;
    private AppearanceSettings.Editor appearanceEditor;
    private CompressionControl englishCompression,transliterationCompression;
    private boolean englishHyphenation;
    private final Runnable appearanceTick=new Runnable(){
        public void run(){
            if(!foreground||appearance==null)return;
            if(currentAppearance!=appearance.active()){
                refreshAppearance();
                applyStyle();
            }
            if(appearance.enabled)ui.postDelayed(this,60_000L-System.currentTimeMillis()%60_000L);
        }
    };
    private TripleTap tripleTap;
    private float tapX,tapY;
    private long tapDown;
    private boolean tapValid;
    private TextCache textCache;
    private final ArrayDeque<LinearLayout> libraryTrail=new ArrayDeque<>();
    private final RequestScope adjacentRequests=new RequestScope();
    private final ExecutorService adjacentWorker=Executors.newSingleThreadExecutor();
    private boolean fetchingAdjacent,legacyReading;
    private int neighborGeneration=-1;
    private long retryAdjacent;
    private long lastScrollMotion;
    private float readingSpeed;
    private int scrollDirection=1;
    private JSONObject activeWork;
    private String activeBook="";
    private String hebrewEdition="",englishEdition="";
    private Spinner hebrewEditionChoice,englishEditionChoice;
    private LinearLayout editionPanel;
    private PrintController printController;
    private final ArrayList<PrintController> printControllers=new ArrayList<>();
    private LibraryRepository library;
    private final RequestScope libraryRequests=new RequestScope();
    private final RequestScope workRequests=new RequestScope();
    private FrameLayout page;
    private LinearLayout libraryPage;
    private LinearLayout libraryRootPage;
    private boolean libraryRootDirty;
    private Runnable refreshLibraryRows;
    private RequestScope.Ticket additionsLoad;
    private String additionsOrigin="";
    private JSONObject libraryData,currentMetadata;
    private final RequestScope commentaryRequests=new RequestScope();
    private final ExecutorService commentaryNetwork=Executors.newSingleThreadExecutor();
    private JSONArray commentaryLinks=new JSONArray();
    private Set<String> commentarySelected=new HashSet<>();
    private RequestScope.Ticket baseTicket;
    private String baseReference="",commentaryState="Open a passage to discover its linked commentary.";
    private boolean commentaryPending=false,embeddedNotes=false;

    private int currentSection=0,currentParagraph=1;
    private String currentSectionSize="";
    private EditText reference;
    private LinearLayout readerTitle;
    private LinearLayout passageHeader;
    private TextView passageTitle;
    private boolean libraryShown=true,haveReading=false;
    private String catalogOrigin="";
    private EditText chapter,verse;
    private TextView status;
    private LinearLayout loadingPage;
    private TextView loadingTitle;
    private Button loadingAction;
    private LoadBar loadingBar,commentaryBar,catalogBar;
    private LoadBar menuCommentaryBar;
    private boolean commentaryFailed,commentaryShown;
    private RequestScope.Ticket openingWork,catalogLoad,commentaryLoad;
    private volatile boolean waitingForText;
    private ReaderSurface surface;
    private ReaderOverlay readerOverlay;
    private ScrollView footnotePanel;
    private TextView footnoteContent;
    private JSONArray openFootnote;
    private int lineSpacing=1;
    private float lineScale=1.85f,flingFriction=1f;
    private int columnSpacing=ReaderSettings.DEFAULT_COLUMN_GAP;
    private float typeSp=18;
    private static final long TYPE_RESIZE_SETTLE_MS=140L;
    private boolean typeResizeDirty,typeResizePreviewPosted;
    private float typeResizeFocusY;
    private final Runnable typeResizePreviewFrame=()->{
        typeResizePreviewPosted=false;
        if(typeResizeDirty&&haveReading)nativePreviewType(typePixels(),typeResizeFocusY);
    };
    private final Runnable settleTypeResize=this::finishTypeResize;
    private String lastStatus="";
    private void queueStatus(){
        if(foreground && alive && statusQueued.compareAndSet(false,true)){
            if(waitingForText)ui.post(readStatus);
            else ui.postDelayed(readStatus,50);
        }
    }

    private final Runnable readStatus=new Runnable(){
        public void run(){
            statusQueued.set(false);
            if(!alive||!foreground||openingWork!=null)return;
            try{
                power.statusRead();
                JSONObject info=new JSONObject(nativeStats());
                String state=info.optString("state");
                if(haveReading&&baseTicket!=null&&info.has("generation")
                    &&info.optInt("generation",-1)!=baseTicket.generation)return;
                if(waitingForText&&(state.equals("ready")||state.equals("partial")||state.equals("error")))hideLoading();
                String label;
                if(state.equals("error")){
                    String reason=info.optString("error","The passage could not be opened.");
                    label="Could not open reader: "+reason+". Use Go to retry.";
                    if(!libraryShown&&!menuShown&&!label.equals(lastStatus))showMenuSection(Section.READING);
                    if(!libraryShown&&!label.equals(lastStatus))showFailure("Open passage",reason);
                }else if(state.equals("ready")||state.equals("partial")){
                    boolean hasNotes=info.optBoolean("embedded_notes");
                    if(embeddedNotes!=hasNotes){embeddedNotes=hasNotes;refreshCommentary();}
                    readerOverlay.update(info);
                    showFootnote(info.optJSONArray("footnote"));
                    if(!readerOverlay.seeking()){
                        warmNeighbors(info);
                        followScroll(info);
                    }
                    // The GPU has swapped the readable base page. Start optional
                    // work only after the host can present it without the cover.
                    if(commentaryPending&&baseTicket!=null&&info.optInt("generation",-1)==baseTicket.generation){
                        commentaryPending=false;
                        RequestScope.Ticket displayed=baseTicket;
                        String ref=baseReference;
                        page.postOnAnimation(()->{
                            if(alive&&foreground&&displayed==baseTicket&&ref.equals(baseReference))discoverCommentary();
                            else if(displayed==baseTicket&&ref.equals(baseReference))commentaryPending=true;
                        });
                    }
                    label=info.optString("selected")+" · Verified source text"+currentSectionSize;
                }else if(!haveReading||state.equals("closed")){
                    label="Open a passage to start reading.";
                }else if(state.equals("requesting")){
                    label="Loading from "+serverLabel()+"…";
                }else if(state.equals("planning")){
                    label="Laying out the passage…";
                }else{
                    label="Starting the renderer…";
                }
                if(!label.equals(lastStatus)){
                    status.setText(label);
                    lastStatus=label;
                    surface.sendAccessibilityEvent(AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED);
                }
            }catch(Exception error){status.setText("Native reader status unavailable.");}
        }
    };

    private int dp(int n){return Math.round(n*getResources().getDisplayMetrics().density);}
    private float typePixels(){return Math.min(180,typeSp*getResources().getDisplayMetrics().scaledDensity);}
    private LinearLayout row(){LinearLayout r=new LinearLayout(this);r.setOrientation(LinearLayout.HORIZONTAL);r.setGravity(android.view.Gravity.CENTER_VERTICAL);return r;}
    private void toolbar(LinearLayout root,LinearLayout content){HorizontalScrollView scroll=new HorizontalScrollView(this);scroll.setHorizontalScrollBarEnabled(false);scroll.addView(content);root.addView(scroll,new LinearLayout.LayoutParams(-1,-2));}
    private Button button(String label,Runnable action){Button b=new Button(this);b.setText(label);b.setTextSize(13);b.setMinWidth(dp(42));b.setMinimumWidth(dp(42));b.setOnClickListener(v->action.run());return b;}
    private EditText number(String hint,String value){EditText t=new EditText(this);t.setText(value);t.setTextColor(Color.WHITE);t.setTextSize(16);t.setSingleLine(true);t.setSelectAllOnFocus(true);t.setInputType(InputType.TYPE_CLASS_NUMBER);t.setContentDescription(hint);t.setHint(hint);t.setLayoutParams(new LinearLayout.LayoutParams(dp(48),-2));return t;}
    @Override public void onCreate(Bundle saved){super.onCreate(saved);
        labBuild="com.bayfitt.reader.gpu.audit".equals(getPackageName())
            &&(getApplicationInfo().flags&android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE)!=0;
        readerAccess=WireReaderAccess.forContext(this);
        if(!labBuild)updates=ReaderUpdates.get(this);
        connectionStatus=readerAccess.status();
        OwnerFetch.setDefaultAccess(readerAccess);
        readerAccess.initialize(()->ui.post(()->{
            if(!alive)return;
            updateConnectionRouteStatus();
            updateConnectionDiagnostics();
            updateEnrollmentPrompt();
            if(waitingForWire&&libraryShown&&!menuShown)showLibrary();
        }));
        root=new LinearLayout(this);root.setOrientation(LinearLayout.VERTICAL);root.setBackgroundColor(Color.rgb(9,12,16));
        root.setOnApplyWindowInsetsListener((v,insets)->{if(android.os.Build.VERSION.SDK_INT>=30){android.graphics.Insets b=insets.getInsets(WindowInsets.Type.systemBars()|WindowInsets.Type.displayCutout());v.setPadding(b.left,b.top,b.right,b.bottom);}else{v.setPadding(insets.getSystemWindowInsetLeft(),insets.getSystemWindowInsetTop(),insets.getSystemWindowInsetRight(),insets.getSystemWindowInsetBottom());}return insets;});
        ArrayList<String> names=new ArrayList<>();try{JSONArray items=new JSONArray(nativeCatalog());for(int i=0;i<items.length();i++){JSONObject item=items.getJSONObject(i);catalog.add(item);String book=item.getString("book");if(!names.contains(book))names.add(book);}}catch(Exception e){throw new IllegalStateException("Compiled chapter catalog invalid",e);}
        android.content.SharedPreferences prefs=getPreferences(MODE_PRIVATE);
        String savedBook=prefs.getString("book","Genesis");int savedChapter=prefs.getInt("chapter",1);int savedVerse=prefs.getInt("verse",3);typeSp=prefs.getFloat("size02",prefs.getInt("size",18));theme=prefs.getInt("theme02",0);lineSpacing=prefs.getInt("lineSpacing04",1);columnSpacing=ReaderSettings.clampColumnGap(prefs.getInt("columnSpacing04",ReaderSettings.DEFAULT_COLUMN_GAP));columnMask=prefs.getInt("columns02",7);
        appearance=AppearanceSettings.load(prefs,theme,readingKelvin(prefs));
        englishHyphenation=prefs.getBoolean("englishHyphenation",true);
        for(int i=0;i<trackScales.length;i++)trackScales[i]=prefs.getFloat("readerTextScale"+i,1f);
        currentAppearance=appearance.active();
        palette=new AppPalette(appearance.profiles[currentAppearance]);
        theme=palette.light?0:1;
        lineScale=prefs.getFloat("lineScale05",lineSpacing==0?1.45f:lineSpacing==2?2.3f:1.85f);
        flingFriction=prefs.getFloat("friction05",1f);
        textCache=new TextCache(new File(getFilesDir(),"verified-reader-texts"),prefs.getInt("cacheMiB05",TextCache.DEFAULT_MIB),CacheRecordCodec.INSTANCE);
        tripleTap=new TripleTap(dp(55));
        passageHeader=row();
        passageHeader.setPaddingRelative(dp(8),dp(2),dp(10),dp(8));
        passageHeader.addView(button("Settings",this::readingSettings),new LinearLayout.LayoutParams(-2,-2));
        passageTitle=new TextView(this);
        passageTitle.setTextSize(17);
        passageTitle.setTypeface(android.graphics.Typeface.DEFAULT,android.graphics.Typeface.BOLD);
        passageTitle.setMaxLines(2);
        passageTitle.setEllipsize(android.text.TextUtils.TruncateAt.END);
        if(android.os.Build.VERSION.SDK_INT>=28)passageTitle.setAccessibilityHeading(true);
        LinearLayout.LayoutParams titleLayout=new LinearLayout.LayoutParams(0,-2,1);
        titleLayout.setMarginStart(dp(12));
        passageHeader.addView(passageTitle,titleLayout);
        passageHeader.setVisibility(View.GONE);
        root.addView(passageHeader,new LinearLayout.LayoutParams(-1,-2));
        page=new FrameLayout(this);
        root.addView(page,new LinearLayout.LayoutParams(-1,0,1));
        menuPane=new ReaderMenu(this,prefs,this::backInMenu,this::closeMenu);
        menuPane.setBackgroundColor(palette.background);
        menuPane.link(Section.HOME,"🍐","Library",this::showLibrary);
        menuPane.link(Section.HOME,Section.READING,()->showMenuSection(Section.READING));
        menuPane.link(Section.HOME,Section.TEXT_SETTINGS,()->showMenuSection(Section.TEXT_SETTINGS));
        menuPane.link(Section.HOME,Section.APPEARANCE,()->showMenuSection(Section.APPEARANCE));
        menuPane.link(Section.HOME,Section.NETWORK,()->showMenuSection(Section.NETWORK));
        menuPane.link(Section.HOME,Section.PRINT,this::openPrint);
        menuPane.link(Section.HOME,Section.STORAGE,()->showMenuSection(Section.STORAGE));
        menuPane.link(Section.HOME,Section.UPDATES,()->showMenuSection(Section.UPDATES));
        menuPane.addSizeControl(prefs,()->palette.apply(menuPane));
        LinearLayout reading=menuPane.panel(Section.READING);
        getSharedPreferences("reader_servers02",MODE_PRIVATE).edit()
                .putString("address","").putString("name","").putString("selected","default").apply();
        readerTitle=bookTitleRow(18);
        reading.addView(readerTitle,new LinearLayout.LayoutParams(-1,-2));
        books=choices(names.toArray(new String[0]),Math.max(0,names.indexOf(savedBook)));
        reading.addView(books);
        LinearLayout nav=row();
        nav.addView(button("◀",()->step(-1)));
        chapter=number("Chapter",String.valueOf(savedChapter));
        nav.addView(chapter,new LinearLayout.LayoutParams(0,-2,2));
        verse=number("Verse",String.valueOf(savedVerse));
        nav.addView(verse,new LinearLayout.LayoutParams(0,-2,1));
        nav.addView(button("Go",()->load()));
        nav.addView(button("▶",()->step(1)));
        reading.addView(nav);
        reference=new EditText(this);reference.setSingleLine(true);reference.setTextSize(14);
        reference.setHint("Reference or daf, e.g. Berakhot 2a");
        reference.setContentDescription("Section reference");
        reading.addView(reference);
        menuButtons(reading,button("Open reference",this::openReference));
        menuButtons(reading,button("Commentary",this::toggleCommentary),button("A−",()->resize(-1)),button("A+",()->resize(1)));
        commentaryPanel=new LinearLayout(this);
        commentaryPanel.setOrientation(LinearLayout.VERTICAL);
        commentaryPanel.setVisibility(View.GONE);
        reading.addView(commentaryPanel);
        status=ReaderMenu.status(reading,"Passage","Open a book in Library");
        editionPanel=new LinearLayout(this);
        editionPanel.setOrientation(LinearLayout.VERTICAL);
        editionPanel.setVisibility(View.GONE);
        settingLabel(editionPanel,"Hebrew edition");
        hebrewEditionChoice=choices(new String[]{"Server default"},0);
        editionPanel.addView(hebrewEditionChoice);
        settingLabel(editionPanel,"English edition");
        englishEditionChoice=choices(new String[]{"Server default"},0);
        editionPanel.addView(englishEditionChoice);
        reading.addView(editionPanel);
        ReaderMenu.heading(reading,"Copy text");
        menuButtons(reading,ClipboardActionButton.copy(this,"Copy Hebrew",()->copy(0)),
            ClipboardActionButton.copy(this,"Copy English",()->copy(2)));
        menuButtons(reading,ClipboardActionButton.copy(this,"Copy Latin",()->copy(1)),
            ClipboardActionButton.copy(this,"Copy plain Latin",()->copy(3)));
        LinearLayout print=menuPane.panel(Section.PRINT);
        menuButtons(print,button("Print settings and sample",this::openPrintSample));
        printPanel=new LinearLayout(this);
        printPanel.setOrientation(LinearLayout.VERTICAL);
        print.addView(printPanel);
        buildSettings(prefs);
        buildStorageSettings(prefs);
        if(labBuild)ReaderMenu.status(menuPane.panel(Section.UPDATES),"Update status",
            "Install Lab updates from the private Tailscale download page.");
        else addUpdateSettings(menuPane.panel(Section.UPDATES));
        LinearLayout networkSettings=menuPane.panel(Section.NETWORK);
        serverStatus=ReaderMenu.status(networkSettings,"Server",serverLabel());
        enrollmentStatus=ReaderMenu.status(networkSettings,"Enrollment status","Checking…");
        enrollmentStatus.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        connectionRouteStatus=ReaderMenu.status(networkSettings,"Transport status","Starting private connection");
        connectionRouteStatus.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        addServerControls(networkSettings);
        advancedConnection=new ConnectionDiagnosticsView(this,false,this::copyAppLog);
        networkSettings.addView(advancedConnection,new LinearLayout.LayoutParams(-1,-2));
        addAppLog(networkSettings);
        surface=new ReaderSurface();
        page.addView(surface,new FrameLayout.LayoutParams(-1,-1));
        readerOverlay=new ReaderOverlay();
        page.addView(readerOverlay,new FrameLayout.LayoutParams(-1,-1));
        addLoadingPage();
        footnotePanel=new ScrollView(this);
        footnotePanel.setFillViewport(false);
        footnotePanel.setVerticalScrollBarEnabled(true);
        footnotePanel.setBackgroundColor(palette.panel);
        footnoteContent=new TextView(this);
        footnoteContent.setTextSize(16);
        footnoteContent.setTextIsSelectable(true);
        footnoteContent.setPadding(dp(18),dp(12),dp(18),dp(16));
        footnotePanel.addView(footnoteContent,new ScrollView.LayoutParams(-1,-2));
        page.addView(footnotePanel,new FrameLayout.LayoutParams(-1,-2,android.view.Gravity.BOTTOM));
        footnotePanel.setVisibility(View.GONE);
        page.addView(menuPane,new FrameLayout.LayoutParams(-1,-1));
        menuPane.setVisibility(View.GONE);
        setContentView(root);
        palette.setWindow(getWindow());
        nativeEmbeddedNotes(prefs.getBoolean("embeddedNotesOn",true));
        root.getViewTreeObserver().addOnGlobalLayoutListener(()->palette.apply(root));
        try{
            library=new LibraryRepository(null,textCache,new TextSizes(()->getAssets().open("text-sizes.bin")));
        }catch(Exception e){throw new IllegalStateException("Library metadata invalid",e);}
        books.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener(){
            private String previous=savedBook;
            public void onItemSelected(AdapterView<?> parent,View view,int position,long id){
                String book=names.get(position);
                if(!book.equals(previous)){
                    previous=book;
                    openQuick(book,1,1);
                }
            }
            public void onNothingSelected(AdapterView<?> parent){}
        });
        verse.setOnEditorActionListener((v,action,event)->{load();return true;});chapter.setOnEditorActionListener((v,action,event)->{load();return true;});
        reference.setOnEditorActionListener((v,action,event)->{openReference();return true;});applyStyle();showLibrary();
        updateEnrollmentPrompt();
    }
    private void menuButtons(LinearLayout box,Button... buttons){
        LinearLayout controls=row();
        controls.setPadding(0,dp(3),0,dp(3));
        for(int i=0;i<buttons.length;i++){
            LinearLayout.LayoutParams layout=new LinearLayout.LayoutParams(0,-2,1);
            if(i>0)layout.setMarginStart(dp(6));
            controls.addView(buttons[i],layout);
        }
        box.addView(controls,new LinearLayout.LayoutParams(-1,-2));
    }

    private String readingOptions(AppPalette colors){
        try{
            JSONObject options=new JSONObject().put("spacing",lineSpacing).put("line_scale",lineScale)
                .put("column_gap_dp",columnSpacing).put("palette",colors.nativeColors)
                .put("track_scales",new JSONArray().put(trackScales[0]).put(trackScales[1]).put(trackScales[2]));
            addPrintLayout(options);
            return options.toString();
        }catch(JSONException invalid){throw new IllegalStateException(invalid);}
    }

    private void refreshAppearance(){
        currentAppearance=appearance.active();
        AppPalette next=new AppPalette(appearance.profiles[currentAppearance]);
        if(next.background!=palette.background||next.ink!=palette.ink||next.marker!=palette.marker
            ||next.chapterMarker!=palette.chapterMarker||next.menuActionInk!=palette.menuActionInk){
            palette=next;
            theme=palette.light?0:1;
            palette.setWindow(getWindow());
        }
        if(appearanceEditor!=null)appearanceEditor.refresh();
        palette.apply(root);
        if(readerOverlay!=null)readerOverlay.invalidate();
    }

    @Override protected void onStart(){
        super.onStart();
        foreground=true;
        getSystemService(DisplayManager.class).registerDisplayListener(rotationListener,ui);
        root.post(()->{
            if(!foreground)return;
            observeDisplayRotation();
            observeWindowRotation();
        });
        power.start(this);
        activeReader=new java.lang.ref.WeakReference<>(this);
        connectionStatus.observe(()->{
            ui.removeCallbacks(connectionRefresh);
            if(foreground)ui.post(connectionRefresh);
        });
        ui.post(connectionRefresh);
        if(commentaryLoad!=null)ui.post(revealCommentary);
        queueStatus();
        if(updates!=null)updates.foreground(true);
        ui.removeCallbacks(appearanceTick);
        ui.post(appearanceTick);
    }

    @Override protected void onStop(){
        foreground=false;
        finishLivePagePreview();
        getSystemService(DisplayManager.class).unregisterDisplayListener(rotationListener);
        if(stopWindowRotationObservation!=null){
            stopWindowRotationObservation.run();
            stopWindowRotationObservation=null;
        }
        surface.removeCallbacks(redrawAfterRotation);
        if(activeReader.get()==this)activeReader.clear();
        connectionStatus.observe(null);
        surface.stopFling();
        ui.removeCallbacks(readStatus);
        statusQueued.set(false);
        ui.removeCallbacks(connectionRefresh);
        ui.removeCallbacks(retryPrefetch);
        ui.removeCallbacks(revealCommentary);
        ui.removeCallbacks(appearanceTick);
        if(updates!=null)updates.foreground(false);
        super.onStop();
    }

    private void applyStyle(){
        if(surface==null||(menuShown&&!livePagePreview))return;
        finishTypeResize();
        if(stylePosted)return;
        stylePosted=true;
        surface.postOnAnimation(()->{
            stylePosted=false;
            if(!menuShown||livePagePreview)configureReading();
        });
    }

    private void configureReading(){
        android.content.SharedPreferences prefs=getPreferences(MODE_PRIVATE);
        nativeReading(readingOptions(palette));
        nativeConfigure(prefs.getBoolean("regularEzraSil",false)?0:6,prefs.getInt("english02",0)==0?1:5,
            columnMask,theme,style.getSelectedItemPosition(),
            prefs.getBoolean("transliterationCantillation",true),typePixels(),0);
    }

    private void resize(int delta){
        float previous=typeSp;
        typeSp=Math.max(8,Math.min(64,typeSp+delta));
        if(typeSp==previous)return;
        saveTypeSize();
        previewTypeResize(surface.getHeight()/2f);
    }

    private void saveTypeSize(){
        getPreferences(MODE_PRIVATE).edit().putFloat("size02",typeSp).apply();
    }

    private void previewTypeResize(float focusY){
        if(!haveReading)return;
        typeResizeDirty=true;
        typeResizeFocusY=focusY;
        if(!typeResizePreviewPosted&&surface!=null){
            typeResizePreviewPosted=true;
            surface.postOnAnimation(typeResizePreviewFrame);
        }
        ui.removeCallbacks(settleTypeResize);
        ui.postDelayed(settleTypeResize,TYPE_RESIZE_SETTLE_MS);
    }

    private void finishTypeResize(){
        ui.removeCallbacks(settleTypeResize);
        if(surface!=null)surface.removeCallbacks(typeResizePreviewFrame);
        typeResizePreviewPosted=false;
        if(!typeResizeDirty)return;
        typeResizeDirty=false;
        if(!haveReading)return;
        nativeResizeType(typePixels(),typeResizeFocusY);
        saveTypeSize();
    }

    private void updateViewport(){nativeViewport(0,true);}

    private void redrawAfterRotationIfNeeded(){
        if(alive&&foreground&&rotationNeedsRedraw&&haveReading&&!libraryShown&&!menuShown&&surface!=null
                &&surface.redrawForRotation())rotationNeedsRedraw=false;
    }

    private void observeDisplayRotation(){
        if(!foreground||surface==null)return;
        Display display=surface.getDisplay();
        if(display==null)return;
        int rotation=display.getRotation();
        if(displayRotation>=0&&displayRotation!=rotation)queueRotationRedraw();
        displayRotation=rotation;
    }

    private void queueRotationRedraw(){
        if(!foreground||surface==null)return;
        rotationNeedsRedraw=true;
        surface.stopFling();
        surface.removeCallbacks(redrawAfterRotation);
        surface.postOnAnimation(redrawAfterRotation);
    }

    private void observeWindowRotation(){
        if(android.os.Build.VERSION.SDK_INT>=32&&stopWindowRotationObservation==null){
            stopWindowRotationObservation=WindowRotation.observe(root,this::queueRotationRedraw);
        }
    }

    private static final class WindowRotation {
        static Runnable observe(View view,Runnable onRotate){
            android.view.AttachedSurfaceControl control=view.getRootSurfaceControl();
            if(control==null)return null;
            // A half turn can change the compositor transform with the same viewport size.
            android.view.AttachedSurfaceControl.OnBufferTransformHintChangedListener listener=
                hint->onRotate.run();
            control.addOnBufferTransformHintChangedListener(listener);
            return ()->control.removeOnBufferTransformHintChangedListener(listener);
        }
    }

    private void addLoadingPage(){
        commentaryBar=new LoadBar(this);
        commentaryBar.setBackgroundColor(palette.background);
        commentaryBar.setVisibility(View.GONE);
        page.addView(commentaryBar,new FrameLayout.LayoutParams(-1,-2,android.view.Gravity.BOTTOM));
        loadingPage=new LinearLayout(this);
        loadingPage.setOrientation(LinearLayout.VERTICAL);
        loadingPage.setBackgroundColor(palette.background);
        loadingPage.setGravity(android.view.Gravity.CENTER_HORIZONTAL);
        loadingPage.setPadding(dp(12),dp(56),dp(12),dp(12));
        loadingPage.setClickable(true);
        loadingPage.setVisibility(View.GONE);
        loadingTitle=libraryLabel(loadingPage,"",23);
        loadingTitle.setMaxLines(3);
        loadingTitle.setEllipsize(android.text.TextUtils.TruncateAt.END);
        loadingTitle.setGravity(android.view.Gravity.CENTER);
        if(android.os.Build.VERSION.SDK_INT>=28)loadingTitle.setAccessibilityHeading(true);
        loadingBar=new LoadBar(this);
        loadingPage.addView(loadingBar,new LinearLayout.LayoutParams(-1,-2));
        loadingAction=button("Back",this::cancelOpeningWork);
        loadingAction.setAllCaps(false);
        loadingPage.addView(loadingAction,new LinearLayout.LayoutParams(-2,-2));
        page.addView(loadingPage,new FrameLayout.LayoutParams(-1,-1));
    }

    private void showLoading(String reference,RequestScope.Ticket work){
        // Only use the label already in hand. A title is never a prerequisite.
        openingWork=work;
        waitingForText=work==null;
        loadingTitle.setText(reference);
        boolean headerVisible=passageHeader.getVisibility()==View.VISIBLE;
        loadingTitle.setVisibility(reference==null||reference.isEmpty()||headerVisible?View.GONE:View.VISIBLE);
        loadingAction.setVisibility(work==null?View.GONE:View.VISIBLE);
        loadingBar.update(work==null?"Loading text…":"Loading book…",work==null?baseTicket:work,readerAccess);
        if(work!=null||!menuShown)loadingPage.bringToFront();
        loadingPage.setVisibility(View.VISIBLE);
        ui.removeCallbacks(readStatus);
        statusQueued.set(false);
        ui.removeCallbacks(connectionRefresh);
        ui.post(connectionRefresh);
    }

    private void cancelOpeningWork(){
        workRequests.cancel();
        hideLoading();
        queueStatus();
    }

    private void hideLoading(){
        waitingForText=false;
        openingWork=null;
        loadingPage.setVisibility(View.GONE);
    }

    private void updatePresentation(){
        boolean readerOnly=!libraryShown&&!menuShown;
        // Keep the reading surface edge-to-edge; Settings stays reachable through
        // the existing triple-tap reader menu while the passage is visible.
        passageHeader.setVisibility(View.GONE);
        menuPane.setVisibility(menuShown?View.VISIBLE:View.GONE);
        if(!readerOnly)commentaryBar.setVisibility(View.GONE);
        else if(commentaryLoad!=null)revealCommentary.run();
        readerOverlay.setVisibility(readerOnly?View.VISIBLE:View.GONE);
        if(!readerOnly)readerOverlay.reset();
        footnotePanel.setVisibility(readerOnly&&openFootnote!=null?View.VISIBLE:View.GONE);
        if(libraryPage!=null)libraryPage.setVisibility(libraryShown&&!menuShown?View.VISIBLE:View.GONE);
        surface.setImportantForAccessibility(readerOnly?View.IMPORTANT_FOR_ACCESSIBILITY_YES:View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        if(android.os.Build.VERSION.SDK_INT>=30){
            android.view.WindowInsetsController controller=getWindow().getInsetsController();
            if(controller!=null){
                controller.setSystemBarsBehavior(android.view.WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                if(readerOnly)controller.hide(WindowInsets.Type.systemBars());
                else controller.show(WindowInsets.Type.systemBars());
            }
        }else{
            int flags=View.SYSTEM_UI_FLAG_FULLSCREEN|View.SYSTEM_UI_FLAG_HIDE_NAVIGATION|View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY;
            View decor=getWindow().getDecorView();
            decor.setSystemUiVisibility(readerOnly?decor.getSystemUiVisibility()|flags:decor.getSystemUiVisibility()&~flags);
        }
        updateViewport();
        if(readerOnly&&rotationNeedsRedraw)surface.postOnAnimation(redrawAfterRotation);
        palette.apply(root);
    }

    private void setReadingMenu(boolean shown){
        if(shown)finishTypeResize();
        if(!shown&&menuShown)finishMenuEdits();
        if(shown&&!menuShown){
            surface.cancelVerseTap();
            readerOverlay.clearSelection();
            surface.stopFling();
            menuPane.bringToFront();
            menuPane.show(Section.HOME);
            updateEditionButtons();
            refreshCommentary();
            serverStatus.setText(serverLabel());
        }
        menuShown=shown;
        tripleTap.reset();
        tapValid=false;
        updatePresentation();
        if(shown)updateConnectionDiagnostics();
        else {
            collapseAppLog();
            applyStyle();
            if(loadingPage.getVisibility()==View.VISIBLE)updateConnectionDiagnostics();
            queueStatus();
        }
    }

    private void finishMenuEdits(){
        finishLivePagePreview();
        finishStorageEdits.run();
        appearanceEditor.finish.run();
        ((android.view.inputmethod.InputMethodManager)getSystemService(INPUT_METHOD_SERVICE))
            .hideSoftInputFromWindow(menuPane.getWindowToken(),0);
        menuPane.requestFocus();
    }

    private void showMenuSection(Section next){
        if(!menuShown)setReadingMenu(true);
        if(menuPane.current()==next)return;
        finishMenuEdits();
        if(menuPane.current()==Section.NETWORK)collapseAppLog();
        menuPane.show(next);
        if(next==Section.TEXT_SETTINGS)refreshTrackSizeLabels();
        palette.apply(menuPane);
        updateConnectionRouteStatus();
        updateConnectionDiagnostics();
    }

    private void backInMenu(){
        Section current=menuPane.current();
        if(current==Section.HOME)closeMenu();
        else showMenuSection(Section.HOME);
    }

    private void closeMenu(){
        setReadingMenu(false);
        if(waitingForWire&&libraryShown&&!readerAccess.setupPending())showLibrary();
    }

    private void readingSettings(){ showMenuSection(Section.HOME); }

    private void openAddressSettings(){
        showMenuSection(Section.NETWORK);
        addressSettings.refreshEnrollment();
        menuPane.reveal(addressSettings);
    }

    private boolean isTripleTap(MotionEvent event){
        if(tripleTap==null)return false;
        switch(event.getActionMasked()){
            case MotionEvent.ACTION_DOWN:
                tapX=event.getRawX();
                tapY=event.getRawY();
                tapDown=event.getEventTime();
                tapValid=true;
                break;
            case MotionEvent.ACTION_POINTER_DOWN:
            case MotionEvent.ACTION_CANCEL:
                tapValid=false;
                tripleTap.reset();
                break;
            case MotionEvent.ACTION_MOVE:
                if(Math.hypot(event.getRawX()-tapX,event.getRawY()-tapY)>dp(12)){
                    tapValid=false;
                    tripleTap.reset();
                }
                break;
            case MotionEvent.ACTION_UP:
                if(tapValid&&event.getEventTime()-tapDown<=260){
                    tapValid=false;
                    return tripleTap.tap(event.getEventTime(),event.getRawX(),event.getRawY());
                }
                tapValid=false;
                tripleTap.reset();
                break;
        }
        return false;
    }

    @Override public boolean dispatchTouchEvent(MotionEvent event){
        if(openingWork==null&&!menuShown&&isTripleTap(event)){
            MotionEvent cancel=MotionEvent.obtain(event);
            cancel.setAction(MotionEvent.ACTION_CANCEL);
            super.dispatchTouchEvent(cancel);
            cancel.recycle();
            setReadingMenu(true);
            return true;
        }
        return super.dispatchTouchEvent(event);
    }

    AlertDialog.Builder dialog(){
        return new AlertDialog.Builder(this){
            @Override public AlertDialog show(){
                AlertDialog dialog=super.show();
                styleDialog(dialog);
                return dialog;
            }
        };
    }

    AppPalette currentPalette(){return palette;}

    void addPrintLayout(JSONObject settings)throws JSONException{
        settings.put("compression_limit",englishCompression.value())
            .put("transliteration_compression_limit",transliterationCompression.value())
            .put("english_hyphenation",englishHyphenation);
    }

    void styleDialog(Dialog dialog){palette.dialog(dialog,menuShown?menuPane:null);}

    Spinner choices(String[] labels,int selected){
        Spinner spinner=new Spinner(this);
        spinner.setAdapter(themedChoices(labels));
        spinner.setSelection(Math.max(0,Math.min(labels.length-1,selected)));
        return spinner;
    }

    private ArrayAdapter<String> themedChoices(String[] labels){
        return new ArrayAdapter<String>(this,android.R.layout.simple_spinner_dropdown_item,labels){
            @Override public View getView(int position,View recycled,ViewGroup parent){
                View view=super.getView(position,recycled,parent);
                palette.apply(view);
                return view;
            }
            @Override public View getDropDownView(int position,View recycled,ViewGroup parent){
                View view=super.getDropDownView(position,recycled,parent);
                view.setBackgroundColor(palette.background);
                palette.apply(view);
                return view;
            }
        };
    }

    private int readingKelvin(android.content.SharedPreferences prefs) {
        return ReaderSettings.clampKelvin(prefs.getInt("temperatureKelvin",
                ReaderSettings.fromPreviousSlider(prefs.getInt("temperature04",0))));
    }

    private TextView settingLabel(LinearLayout box,String text) {
        TextView label=new TextView(this);
        label.setTextColor(Color.WHITE);
        label.setText(text);
        label.setPadding(dp(4),dp(9),dp(4),dp(2));
        box.addView(label);
        return label;
    }

    private SeekBar slider(LinearLayout box,String label,int max,int value) {
        settingLabel(box,label);
        SeekBar slider=AppPalette.slider(this);
        slider.setMax(max);
        slider.setProgress(value);
        slider.setContentDescription(label);
        box.addView(slider);
        return slider;
    }

    private void onSlider(SeekBar slider,java.util.function.IntConsumer moved){
        onSlider(slider,moved,false);
    }

    private void onSlider(SeekBar slider,java.util.function.IntConsumer moved,boolean previewOnPage){
        slider.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener(){
            public void onProgressChanged(SeekBar bar,int progress,boolean user){if(user)moved.accept(progress);}
            public void onStartTrackingTouch(SeekBar bar){
                if(previewOnPage&&!livePagePreview&&menuShown&&!libraryShown&&haveReading){
                    livePagePreview=true;
                    menuPane.isolateSlider(bar);
                }
            }
            public void onStopTrackingTouch(SeekBar bar){
                if(previewOnPage)finishLivePagePreview();
            }
        });
    }

    private void finishLivePagePreview(){
        if(!livePagePreview)return;
        livePagePreview=false;
        configureReading();
        menuPane.restoreAfterPreview(palette.background);
        readingPreview.refreshVisiblePreview();
    }

    private void refreshTrackSizeLabels(){
        for(int i=0;i<trackScales.length;i++){
            if(trackSizeSliders[i]==null)continue;
            float value=Math.max(8f,Math.min(64f,Math.round(typeSp*trackScales[i]*2f)/2f));
            trackSizeSliders[i].setProgress(Math.round((value-8f)*2f));
            trackSizeLabels[i].setText(String.format(Locale.ROOT,"%s text size · %.1f",TRACK_NAMES[i],value));
        }
    }

    private void onChoice(Spinner spinner,Runnable change){
        spinner.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener(){
            public void onItemSelected(AdapterView<?> parent,View view,int position,long id){change.run();}
            public void onNothingSelected(AdapterView<?> parent){}
        });
    }

    private float frictionAt(int progress){return (50+progress)/100f;}

    private ScrollView frictionTest(SeekBar friction) {
        ScrollView sample=new ScrollView(this){
            private final FlingMotion motion=new FlingMotion(this,(delta,speed)->scrollBy(0,delta));
            @Override public void fling(int velocity){motion.start(velocity,frictionAt(friction.getProgress()));}
            @Override public boolean onTouchEvent(MotionEvent event){
                if(event.getActionMasked()==MotionEvent.ACTION_DOWN){
                    motion.stop();
                    getParent().requestDisallowInterceptTouchEvent(true);
                }
                return super.onTouchEvent(event);
            }
            @Override protected void onDetachedFromWindow(){
                motion.stop();
                super.onDetachedFromWindow();
            }
        };
        sample.setNestedScrollingEnabled(false);
        LinearLayout rows=new LinearLayout(this);
        rows.setOrientation(LinearLayout.VERTICAL);
        for(int i=1;i<=30;i++)libraryLabel(rows,i+"   אָב  ·  Av  ·  Father",16);
        sample.addView(rows);
        sample.setContentDescription("Flick test area");
        sample.setBackgroundColor(palette.panel);
        return sample;
    }

    private ServerOrigin selectedServer() throws IOException {
        return readerAccess.settings().origin;
    }

    private boolean needsAddress(){
        return !readerAccess.setupPending() && ReaderEnrollmentUiState.needsInvitation(
                readerAccess.enrolledSerial(), readerAccess.settings().hubId,
                readerAccess.enrollmentStatus());
    }

    private void updateEnrollmentPrompt(){
        if(labBuild||!alive||readerAccess==null||readerAccess.setupPending())return;
        String serial=readerAccess.enrolledSerial();
        if(ReaderEnrollmentUiState.isVerifiedSerial(serial)){
            if(enrollmentDialog!=null&&enrollmentDialog.isShowing())enrollmentDialog.dismiss();
            enrollmentDialog=null;
            firstRunAccess=null;
            if(addressSettings!=null)addressSettings.refreshEnrollment();
            return;
        }
        if(!ReaderEnrollmentUiState.needsInvitation(serial,readerAccess.settings().hubId,
                readerAccess.enrollmentStatus()))return;
        if(enrollmentDialog!=null&&enrollmentDialog.isShowing())return;

        firstRunAccess=new ReaderAddressSettings(this,readerAccess,serverChecks,true,
                this::finishFirstRunEnrollment);
        firstRunAccess.setPadding(dp(18),dp(16),dp(18),dp(16));
        firstRunAccess.setBackgroundColor(palette.panel);
        palette.apply(firstRunAccess);
        ScrollView content=new ScrollView(this);
        content.setFillViewport(true);
        content.setBackgroundColor(palette.panel);
        content.addView(firstRunAccess,new ScrollView.LayoutParams(-1,-2));

        Dialog dialog=new Dialog(this);
        dialog.setContentView(content);
        dialog.setCancelable(false);
        dialog.setCanceledOnTouchOutside(false);
        dialog.show();
        Window window=dialog.getWindow();
        if(window!=null){
            window.setBackgroundDrawableResource(android.R.color.transparent);
            int available=getResources().getDisplayMetrics().widthPixels-dp(32);
            window.setLayout(Math.max(dp(240),Math.min(available,dp(520))),-2);
        }
        enrollmentDialog=dialog;
    }

    private void finishFirstRunEnrollment(){
        if(!ReaderEnrollmentUiState.isVerifiedSerial(readerAccess.enrolledSerial()))return;
        if(enrollmentDialog!=null&&enrollmentDialog.isShowing())enrollmentDialog.dismiss();
        enrollmentDialog=null;
        firstRunAccess=null;
        if(updates!=null)updates.addressChanged();
        updateConnectionRouteStatus();
        if(addressSettings!=null)addressSettings.refreshEnrollment();
        serverStatus.setText(serverLabel());
        serverChanged();
    }

    private String serverLabel(){
        return readerAccess==null||readerAccess.settings().hubId.isEmpty()
                ?"Signed Tor address":"Private hub";
    }

    private void keepScreenOn(boolean enabled){
        if(enabled)getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        else getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
    }

    /** The switch controls whether a cap applies. Keep the last slider value while unlimited. */
    private final class CompressionControl {
        final String name;
        final SettingsCheckRow limited;
        final TextView label;
        final SeekBar maximum;

        CompressionControl(LinearLayout box,android.content.SharedPreferences prefs,String name,int initial){
            this.name=name;
            limited=new SettingsCheckRow(MainActivity.this,"Limit "+name+" compression",
                prefs.getBoolean("limit"+name+"Compression",true),null);
            box.addView(limited,new LinearLayout.LayoutParams(-1,dp(56)));
            label=settingLabel(box,"");
            maximum=AppPalette.slider(MainActivity.this);
            maximum.setMax(65);
            maximum.setProgress(prefs.getInt("max"+name+"Compression",initial));
            maximum.setContentDescription("Maximum "+name+" compression");
            box.addView(maximum);
            update();
        }

        void listen(Runnable change){
            limited.setOnCheckedChangeListener((view,on)->{update();change.run();});
            onSlider(maximum,percent->{update();change.run();},true);
        }

        void update(){
            int percent=maximum.getProgress();
            maximum.setEnabled(limited.isChecked());
            label.setText(limited.isChecked()
                ?"Maximum "+name+" compression · "+(percent==0?"0% (off)":percent+"%")
                :name+" compression · Unlimited");
        }

        Object value(){return limited.isChecked()?maximum.getProgress():JSONObject.NULL;}

        void save(android.content.SharedPreferences.Editor editor){
            editor.putBoolean("limit"+name+"Compression",limited.isChecked())
                .putInt("max"+name+"Compression",maximum.getProgress());
        }
    }

    private void buildSettings(android.content.SharedPreferences prefs){
        LinearLayout box=menuPane.panel(Section.TEXT_SETTINGS);
        SettingsCheckRow keepOn=new SettingsCheckRow(this,"Keep screen on",
            prefs.getBoolean("keepScreenOn",true),(view,enabled)->{
            keepScreenOn(enabled);
            prefs.edit().putBoolean("keepScreenOn",enabled).apply();
        });
        keepScreenOn(keepOn.isChecked());
        final Runnable[] apply={()->{}};
        appearanceEditor=new AppearanceSettings.Editor(this,appearance,prefs,()->apply[0].run());
        menuPane.panel(Section.APPEARANCE).addView(appearanceEditor);
        ReadingPreview preview=readingPreview=new ReadingPreview(this);
        LinearLayout compression=new LinearLayout(this);
        compression.setOrientation(LinearLayout.VERTICAL);
        LinearLayout limits=new LinearLayout(this);
        limits.setOrientation(LinearLayout.VERTICAL);
        int sampleHeight=dp(142);
        compression.addView(preview,new LinearLayout.LayoutParams(-1,sampleHeight));
        compression.addView(limits,new LinearLayout.LayoutParams(-1,-2));
        compression.addOnLayoutChangeListener((view,left,top,right,bottom,oldLeft,oldTop,oldRight,oldBottom)->{
            boolean sideBySide=right-left>=dp(600);
            int orientation=sideBySide?LinearLayout.HORIZONTAL:LinearLayout.VERTICAL;
            if(compression.getOrientation()==orientation)return;
            compression.setOrientation(orientation);
            LinearLayout.LayoutParams sample=new LinearLayout.LayoutParams(
                sideBySide?0:-1,sampleHeight,sideBySide?46:0);
            sample.setMarginEnd(sideBySide?dp(12):0);
            preview.setLayoutParams(sample);
            limits.setLayoutParams(new LinearLayout.LayoutParams(sideBySide?0:-1,-2,sideBySide?54:0));
        });
        box.addView(compression,new LinearLayout.LayoutParams(-1,-2));
        englishCompression=new CompressionControl(limits,prefs,"English",35);
        transliterationCompression=new CompressionControl(limits,prefs,"Transliteration",0);
        for(int i=0;i<trackScales.length;i++){
            final int track=i;
            trackSizeLabels[track]=settingLabel(box,"");
            SeekBar size=AppPalette.slider(this);
            size.setMax(112);
            size.setContentDescription(TRACK_NAMES[track]+" text size");
            trackSizeSliders[track]=size;
            box.addView(size);
            onSlider(size,progress->{
                trackScales[track]=(8f+progress/2f)/typeSp;
                prefs.edit().putFloat("readerTextScale"+track,trackScales[track]).apply();
                refreshTrackSizeLabels();
                apply[0].run();
            },true);
        }
        refreshTrackSizeLabels();
        SettingsCheckRow hyphenation=new SettingsCheckRow(this,"Hyphenate English",englishHyphenation,null);
        box.addView(hyphenation,new LinearLayout.LayoutParams(-1,dp(56)));
        String[] families={"Sans","Serif"};
        settingLabel(box,"Hebrew font");
        // 0.7.3 persisted useEzraSilSr=false even when the user never chose a font.
        // Start everyone on SR once, then remember an explicit regular Ezra choice.
        Spinner hFont=choices(new String[]{"Ezra SIL SR","Ezra SIL"},prefs.getBoolean("regularEzraSil",false)?1:0);
        hFont.setContentDescription("Hebrew font");
        box.addView(hFont);
        settingLabel(box,"English font");
        Spinner eFont=choices(families,prefs.getInt("english02",0));
        eFont.setContentDescription("English font");
        box.addView(eFont);
        settingLabel(box,"Transliteration font");
        int savedStyle=prefs.getInt("style",0);
        Spinner latinFont=choices(families,savedStyle==1?1:0);
        latinFont.setContentDescription("Transliteration font");
        style=latinFont;
        box.addView(latinFont);
        SettingsCheckRow cantillation=new SettingsCheckRow(this,"Show cantillation in transliteration",
            prefs.getBoolean("transliterationCantillation",savedStyle!=2),null);
        box.addView(cantillation,new LinearLayout.LayoutParams(-1,dp(56)));

        SeekBar leading=slider(box,"Line spacing",140,Math.max(0,Math.min(140,Math.round(lineScale*100)-125)));
        SeekBar gap=slider(box,"Column spacing",ReaderSettings.MAX_COLUMN_GAP,columnSpacing);

        SeekBar friction=slider(box,"Flick friction",150,Math.max(0,Math.min(150,Math.round(flingFriction*100)-50)));
        TextView frictionLabel=settingLabel(box,"");
        Runnable change=()->{
            englishHyphenation=hyphenation.isChecked();
            lineScale=(125+leading.getProgress())/100f;
            columnSpacing=gap.getProgress();
            flingFriction=frictionAt(friction.getProgress());
            android.content.SharedPreferences.Editor editor=prefs.edit();
            englishCompression.save(editor);
            transliterationCompression.save(editor);
            editor.putBoolean("regularEzraSil",hFont.getSelectedItemPosition()==1)
                .putInt("english02",eFont.getSelectedItemPosition())
                .putInt("style",latinFont.getSelectedItemPosition())
                .putBoolean("transliterationCantillation",cantillation.isChecked()).putFloat("lineScale05",lineScale)
                .putInt("columnSpacing04",columnSpacing).putFloat("friction05",flingFriction)
                .putInt("columns02",columnMask)
                .putBoolean("englishHyphenation",englishHyphenation).apply();
            appearance.save(prefs);
            refreshAppearance();
            ui.removeCallbacks(appearanceTick);
            if(foreground && appearance.enabled)ui.post(appearanceTick);
            frictionLabel.setText(String.format(Locale.ROOT,"%.2f× standard friction",flingFriction));
            AppPalette previewColors=new AppPalette(appearance.profiles[appearance.selected]);
            preview.update(readingOptions(previewColors),hFont.getSelectedItemPosition(),
                eFont.getSelectedItemPosition(),latinFont.getSelectedItemPosition(),cantillation.isChecked(),columnMask);
            applyStyle();
        };
        apply[0]=change;
        englishCompression.listen(change);
        transliterationCompression.listen(change);
        hyphenation.setOnCheckedChangeListener((view,on)->change.run());
        cantillation.setOnCheckedChangeListener((view,on)->change.run());
        onSlider(friction,value->change.run());
        settingLabel(box,"Flick to test");
        box.addView(frictionTest(friction),new LinearLayout.LayoutParams(-1,dp(135)));
        for(int i=0;i<3;i++){
            final int bit=1<<i;
            SettingsCheckRow toggle=new SettingsCheckRow(this,
                new String[]{"Hebrew","Transliteration","English"}[i],(columnMask&bit)!=0,(button,on)->{
                int next=on?columnMask|bit:columnMask&~bit;
                if(next==0){button.setChecked(true);return;}
                columnMask=next;
                change.run();
            });
            box.addView(toggle,new LinearLayout.LayoutParams(-1,dp(56)));
        }
        box.addView(keepOn,new LinearLayout.LayoutParams(-1,dp(56)));
        onSlider(leading,value->change.run());
        onSlider(gap,value->change.run());
        for(Spinner choice:new Spinner[]{hFont,eFont,latinFont})onChoice(choice,change);
        change.run();
    }

    private void buildStorageSettings(android.content.SharedPreferences prefs){
        LinearLayout box=menuPane.panel(Section.STORAGE);
        int initialCache=prefs.getInt("cacheMiB05",TextCache.DEFAULT_MIB);
        settingLabel(box,"Downloaded texts · maximum MiB");
        EditText cacheLimit=number("Maximum storage in MiB, 0 disables caching",Integer.toString(initialCache));
        cacheLimit.setLayoutParams(new LinearLayout.LayoutParams(-1,-2));
        box.addView(cacheLimit);
        TextView usage=ReaderMenu.status(box,"Storage used",cacheUsage());
        menuButtons(box,button("Clear downloaded text cache",()->{
            textCache.clear();
            usage.setText(cacheUsage());
        }));

        Runnable saveCacheLimit=()->{
            try{
                int maximum=TextCache.limitMiB(Integer.parseInt(cacheLimit.getText().toString()));
                if(maximum!=prefs.getInt("cacheMiB05",TextCache.DEFAULT_MIB)){
                    prefs.edit().putInt("cacheMiB05",maximum).apply();
                    textCache.setLimit(maximum);
                    usage.setText(cacheUsage());
                }
                cacheLimit.setError(null);
            }catch(NumberFormatException invalid){
                cacheLimit.setError("Enter a number from 0 to "+TextCache.MAX_MIB);
            }
        };
        cacheLimit.setOnFocusChangeListener((field,focused)->{if(!focused)saveCacheLimit.run();});
        cacheLimit.setOnEditorActionListener((v,action,event)->{saveCacheLimit.run();return false;});
        finishStorageEdits=()->{if(cacheLimit.hasFocus())saveCacheLimit.run();};
    }

    private String cacheUsage(){
        return String.format(Locale.ROOT,"%.1f MiB of downloaded texts",textCache.size()/1048576.0);
    }

    private void openPrint(){
        showMenuSection(Section.PRINT);
        finishTypeResize();
        if(!haveReading)return;
        printPanel.removeAllViews();
        printPanel.setVisibility(View.VISIBLE);
        menuButtons(printPanel,button("Print / Save PDF",this::openPassagePrint));
        palette.apply(printPanel);
    }

    private void openPrintSample(){
        basicPrintController().showSampleOnly(ServerOrigin.DEFAULT);
    }

    private PrintController basicPrintController(){
        if(printController==null){
            printController=new PrintController(this,catalog,library,null);
            printControllers.add(printController);
        }
        return printController;
    }

    private void openPassagePrint(){
        if(!haveReading)return;
        try{
            ServerOrigin origin=selectedServer();
            if(currentMetadata!=null&&!legacyReading){
                ArrayList<JSONObject> sections=new ArrayList<>();
                String title=currentMetadata.getString("title");
                JSONArray entries=currentMetadata.getJSONArray("sections");
                for(int i=0;i<entries.length();i++)sections.add(new JSONObject().put("book",title).put("chapter",i+1));
                PrintController controller=new PrintController(this,sections,library,currentMetadata,hebrewEdition,englishEdition);
                printControllers.add(controller);
                controller.showInline(null,title,""+(currentSection+1),""+currentParagraph,typeSp,columnMask,origin);
            }else{
                basicPrintController().showInline(null,activeBook,chapter.getText().toString(),verse.getText().toString(),typeSp,columnMask,origin);
            }
        }catch(Exception error){showFailure("Print / Save PDF",error.getMessage());}
    }

    private JSONObject chosen(String book,int number){
        for(JSONObject item:catalog){
            if(item.optString("book").equals(book)&&item.optInt("chapter")==number)return item;
        }
        return null;
    }

    private void step(int delta){
        if(!haveReading){load();return;}
        if(currentMetadata!=null){
            int next=currentSection+delta;
            if(next<0||next>=currentMetadata.optJSONArray("sections").length()){
                Toast.makeText(this,"End of this work",Toast.LENGTH_SHORT).show();
                return;
            }
            openSection(currentMetadata,next,1);
        }else openQuick(activeBook,currentSection+1+delta,1);
    }

    private void load(){
        try{
            int paragraph=Integer.parseInt(verse.getText().toString());
            if(paragraph<1)throw new NumberFormatException();
            if(currentMetadata!=null){
                String address=chapter.getText().toString().trim();
                JSONArray sections=currentMetadata.getJSONArray("sections");
                JSONObject present=sections.getJSONObject(currentSection);
                String ref=present.getString("ref"), suffix=present.getString("address");
                String prefix=ref.substring(0,ref.length()-suffix.length());
                for(int i=0;i<sections.length();i++){
                    String candidate=sections.getJSONObject(i).getString("ref");
                    if(candidate.equalsIgnoreCase(address)||candidate.equalsIgnoreCase(prefix+address)){
                        openSection(currentMetadata,i,paragraph);
                        return;
                    }
                }
                throw new IOException("Choose an existing chapter, section or daf");
            }
            openQuick(books.getSelectedItem().toString(),Integer.parseInt(chapter.getText().toString()),paragraph);
        }catch(Exception error){
            showFailure("Open passage",error instanceof NumberFormatException?
                "Enter a chapter and positive verse number.":error.getMessage());
        }
    }

    private void openQuick(String book,int number,int paragraph){
        withMetadata(book,book+" "+number,metadata->{
            int index=LibraryRepository.sectionIndex(metadata,book+" "+number);
            if(index<0)throw new IOException("Choose a chapter in Library");
            openSection(metadata,index,paragraph);
        });
    }

    private interface MetadataAction {void accept(JSONObject meta)throws Exception;}

    private void withMetadata(String title,String heading,MetadataAction action){
        try{
            ServerOrigin origin=selectedServer();
            if(!origin.cacheKey().equals(catalogOrigin))throw new IOException("The selected library is still loading.");
            JSONObject work=library.works.get(title);
            if(work==null)throw new IOException("Choose an existing library work");
            RequestScope.Ticket ticket=workRequests.begin(origin);
            ticket.measured("book indexes",0,1,0,library.sizes.metadataBytes(work),0);
            showLoading(heading,ticket);
            network.execute(()->{
                try{
                    if(ticket.canceled())return;
                    JSONObject metadata=library.publicMetadata(ticket.origin,work,ticket);
                    ui.post(()->workRequests.publish(ticket,()->{
                        if(!alive)return;
                        if(openingWork==ticket)hideLoading();
                        try{if(selectedServer().equals(ticket.origin))action.accept(metadata);}
                        catch(Exception error){showFailure("Open book",error.getMessage());}
                    }));
                }catch(Exception error){
                    ui.post(()->workRequests.publish(ticket,()->{
                        if(openingWork==ticket)hideLoading();
                        if(alive)showFailure("Open book",serverError(error));
                    }));
                }finally{ticket.finished();}
            });
        }catch(Exception error){showFailure("Open book",error.getMessage());}
    }

    private String serverError(Exception error){return error instanceof javax.net.ssl.SSLException?"TLS verification failed. Check this server's certificate; normal HTTPS trust is required.":error instanceof java.net.SocketTimeoutException?"Selected server timed out. Retry or choose another server; no fallback was used.":error instanceof IOException&&error.getMessage()!=null&&!(error instanceof java.net.UnknownHostException)&&!(error instanceof java.net.ConnectException)?error.getMessage():"Selected server unavailable or response rejected. No fallback was used.";}
    private TextView libraryLabel(LinearLayout box,String text,int size){TextView v=new TextView(this);v.setText(text);v.setTextSize(size);v.setTextColor(palette.ink);v.setPadding(dp(12),dp(8),dp(12),dp(8));box.addView(v);return v;}
    private String hebrewTitle(String english) {
        JSONObject work=library==null?null:library.works.get(english);
        if(work!=null&&!work.optString("heTitle").isEmpty())return work.optString("heTitle");
        if(english.equals("Genesis"))return "בראשית";
        if(english.equals("Proverbs"))return "משלי";
        return "";
    }

    private LinearLayout bookTitleRow(int size) {
        LinearLayout titles=row();
        titles.setLayoutDirection(View.LAYOUT_DIRECTION_LTR);
        titles.setMinimumHeight(dp(48));
        for(int side=0;side<2;side++) {
            TextView title=new TextView(this);
            title.setTextSize(size);
            title.setTextColor(palette.ink);
            title.setPadding(dp(6),dp(6),dp(6),dp(6));
            titles.addView(title,new LinearLayout.LayoutParams(0,-2,1));
        }
        return titles;
    }

    private void bindBookTitle(LinearLayout titles,String hebrew,String english) {
        TextView left=(TextView)titles.getChildAt(0),right=(TextView)titles.getChildAt(1);
        boolean bilingual=hebrew.codePoints().anyMatch(ch->ch>='א'&&ch<='ת');
        left.setVisibility(bilingual?View.VISIBLE:View.INVISIBLE);
        left.setText(bilingual?hebrew:"");
        left.setTextDirection(View.TEXT_DIRECTION_RTL);
        left.setGravity(android.view.Gravity.RIGHT|android.view.Gravity.CENTER_VERTICAL);
        right.setText(english);
        right.setTextDirection(View.TEXT_DIRECTION_FIRST_STRONG_LTR);
        right.setGravity(android.view.Gravity.LEFT|android.view.Gravity.CENTER_VERTICAL);
        palette.apply(titles);
    }

    private LinearLayout libraryBase(String title,String hebrew){
        if(libraryPage!=null)page.removeView(libraryPage);
        libraryPage=new LinearLayout(this);
        libraryPage.setOrientation(LinearLayout.VERTICAL);
        libraryPage.setBackgroundColor(Color.rgb(9,12,16));
        page.addView(libraryPage,new FrameLayout.LayoutParams(-1,-1));
        if(title!=null){
            LinearLayout titles=bookTitleRow(24);
            bindBookTitle(titles,hebrew,title);
            LinearLayout.LayoutParams heading=new LinearLayout.LayoutParams(-1,-2);
            heading.bottomMargin=dp(8);
            libraryPage.addView(titles,heading);
        }
        return libraryPage;
    }
    private void cancelCatalogLoad(){
        libraryRequests.cancel();
        if(additionsLoad!=null){
            additionsLoad=null;
            additionsOrigin="";
        }
        if(catalogLoad==null)return;
        // A saved catalog may still be in the back stack while its refresh
        // is canceled. Returning to it must not revive a stale progress bar.
        catalogBar.setVisibility(View.GONE);
        if(startupConnection!=null)startupConnection.setVisibility(View.GONE);
        if(catalogLoad.origin.usesPrivateWire())connectionStatus.cancelCatalog();
        catalogLoad=null;
        catalogBar=null;
        startupConnection=null;
    }
    private void showReader(){
        cancelCatalogLoad();
        workRequests.cancel();
        libraryShown=false;
        setReadingMenu(false);
    }

    private void showFootnote(JSONArray note){
        if(note==null){
            openFootnote=null;
            footnotePanel.setVisibility(View.GONE);
            return;
        }
        if(openFootnote==null||!note.toString().equals(openFootnote.toString())){
            openFootnote=note;
            footnoteContent.setText("Footnote "+note.optString(0)+"\n"+note.optString(1));
            footnotePanel.scrollTo(0,0);
            int height=Math.max(dp(56),Math.min(page.getHeight()/3,dp(240)));
            footnotePanel.setLayoutParams(new FrameLayout.LayoutParams(-1,height,android.view.Gravity.BOTTOM));
        }
        footnotePanel.setBackgroundColor(palette.panel);
        palette.apply(footnoteContent);
        footnotePanel.setVisibility(!menuShown&&!libraryShown?View.VISIBLE:View.GONE);
    }

    private void openLibraryHistory(){
        surface.stopFling();
        menuShown=false;
        libraryShown=true;
        if(libraryPage==null||(libraryData==null&&catalogLoad==null)){showLibrary();return;}
        if(libraryPage.getParent()==null)page.addView(libraryPage,new FrameLayout.LayoutParams(-1,-1));
        libraryPage.bringToFront();
        refreshLibraryRootIfNeeded();
        updatePresentation();
        updateConnectionDiagnostics();
    }

    private void popLibrary(){
        workRequests.cancel();
        if(libraryTrail.isEmpty()){
            super.onBackPressed();
            return;
        }
        page.removeView(libraryPage);
        libraryPage=libraryTrail.pop();
        openLibraryHistory();
    }

    private void serverChanged(){
        commentaryRequests.cancel();
        adjacentRequests.cancel();
        fetchingAdjacent=false;
        baseTicket=null;
        commentaryPending=false;
        commentaryLinks=new JSONArray();
        commentarySelected.clear();
        cancelCatalogLoad();
        requests.cancel();
        workRequests.cancel();
        libraryData=null;
        libraryRootPage=null;
        libraryRootDirty=false;
        refreshLibraryRows=null;
        additionsOrigin="";
        catalogOrigin="";
        closeRenderedReader();
        currentMetadata=null;
        activeWork=null;
        activeBook="";
        showLibrary();
    }

    private void showLibrary(){
        cancelCatalogLoad();
        setReadingMenu(false);
        closeRenderedReader();
        surface.stopFling();
        libraryShown=true;
        menuShown=false;
        libraryTrail.clear();
        libraryRootPage=null;
        refreshLibraryRows=null;
        LinearLayout box=libraryBase(null,"");
        LinearLayout actions=row();
        actions.addView(button("Settings",this::readingSettings));
        toolbar(box,actions);
        if(readerAccess.setupPending()){
            waitingForWire=true;
            libraryLabel(box,"Starting the private connection. First launch can take up to two minutes.",16);
            ConnectionDiagnosticsView console=new ConnectionDiagnosticsView(this,true,this::copyAppLog);
            startupConnection=console;
            box.addView(console,new LinearLayout.LayoutParams(-1,-2));
            updateConnectionDiagnostics();
            updatePresentation();
            return;
        }
        waitingForWire=false;
        if(needsAddress()){
            libraryLabel(box,"Connect with the signed Reader invitation you received.",15);
            box.addView(button("Open Access settings",this::openAddressSettings));
            updatePresentation();
            return;
        }
        if(readerAccess.settings().hubId.isEmpty()
                &&ReaderEnrollmentUiState.isVerifiedSerial(readerAccess.enrolledSerial())){
            libraryLabel(box,"Your Reader enrollment is saved, but the private connection is unavailable. Check your network and retry; you do not need another invitation.",15);
            box.addView(button("Retry connection",()->readerAccess.retrySavedAccess(()->ui.post(()->{
                if(alive){updateConnectionRouteStatus();serverStatus.setText(serverLabel());showLibrary();}
            }))));
            updatePresentation();
            return;
        }
        if(haveReading)actions.addView(button("Continue reading",this::showReader));
        else {
            android.content.SharedPreferences last=getPreferences(MODE_PRIVATE);
            actions.addView(button("Last reading",()->{
                String recent=last.getString("libraryWork03","");
                if(recent.isEmpty()){load();return;}
                withMetadata(recent,last.getString("libraryRef05",recent),metadata->{
                    int section=LibraryRepository.sectionIndex(metadata,last.getString("libraryRef05",""));
                    openSection(metadata,section>=0?section:last.getInt("librarySection03",0),last.getInt("libraryParagraph03",1));
                });
            }));
        }
        libraryRootPage=box;
        libraryRootDirty=false;
        updatePresentation();
        startupConnection=null;
        try{
            final ServerOrigin origin=selectedServer();
            catalogOrigin=origin.cacheKey();
            library.useCatalog(null);
            libraryData=library.localCatalog();
            libraryContents(libraryData.getJSONArray("toc"));
            discoverServerAdditions(origin);
        }catch(Exception error){showFailure("Open library",error.getMessage());}
    }

    private void loadLibraryCatalog(RequestScope.Ticket ticket,LinearLayout box,TextView progress,
                                    ConnectionDiagnosticsView console){
        boolean standard=console!=null;
        boolean showedCache=false;
        try{
            JSONObject cached=null;
            if(standard){
                try{cached=library.cachedCatalog(ticket.origin,ticket);}catch(Exception incompleteCache){
                    if(ticket.canceled())return;
                }
            }
            if(cached!=null){
                final JSONObject saved=cached;
                showedCache=true;
                connectionStatus.cachedCatalog();
                ui.post(()->libraryRequests.publish(ticket,()->displayLibraryCatalog(ticket,box,saved)));
            }
            if(standard&&!ticket.canceled())connectionStatus.update(ReaderConnectionStatus.Step.CATALOG,
                showedCache?"Refreshing in background":"Loading verified catalog",ReaderConnectionStatus.WORKING);
            JSONObject data=library.catalog(ticket.origin,ticket);
            if(standard&&!ticket.canceled())connectionStatus.update(ReaderConnectionStatus.Step.CATALOG,
                "Verified catalog ready",ReaderConnectionStatus.COMPLETE);
            final boolean preserveList=showedCache;
            ui.post(()->libraryRequests.publish(ticket,()->{
                if(!alive)return;
                box.removeView(progress);
                finishCatalogProgress(ticket,box);
                if(console!=null){
                    box.removeView(console);
                    if(startupConnection==console)startupConnection=null;
                }
                if(preserveList){
                    // Keep choices and search results stable until the next visit to the library root.
                    libraryData=data;
                    catalogOrigin=ticket.origin.cacheKey();
                }else displayLibraryCatalog(ticket,box,data);
                updateConnectionDiagnostics();
            }));
        }catch(Exception error){
            if(standard&&!ticket.canceled()){
                String reason=error instanceof org.json.JSONException?"catalog JSON or schema rejected"
                    :error instanceof IOException?"catalog transport or validation error":"catalog processing error";
                readerAccess.diagnostics().event("Android catalog failed ("+reason+")");
                connectionStatus.update(ReaderConnectionStatus.Step.CATALOG,
                    showedCache?"Offline · saved catalog available":"Could not load catalog",ReaderConnectionStatus.FAILED);
            }
            final boolean hadCache=showedCache;
            ui.post(()->libraryRequests.publish(ticket,()->{
                if(!alive)return;
                finishCatalogProgress(ticket,box);
                if(hadCache&&console!=null){
                    box.removeView(console);
                    if(startupConnection==console)startupConnection=null;
                    progress.setText("Offline · saved catalog available");
                    Button retry=button("Retry live catalog",()->{libraryData=null;showLibrary();});
                    box.addView(retry,box.indexOfChild(progress)+1,new LinearLayout.LayoutParams(-1,-2));
                    palette.apply(retry);
                }else progress.setText(serverError(error));
                if(standard&&!hadCache){
                    LinearLayout approval=row();
                    if(!ReaderEnrollmentUiState.isVerifiedSerial(readerAccess.enrolledSerial()))
                        approval.addView(button("Open Access settings",this::openAddressSettings));
                    approval.addView(button("Try again",()->{libraryData=null;showLibrary();}));
                    box.addView(approval);
                }
                progress.setVisibility(View.VISIBLE);
                updateConnectionDiagnostics();
            }));
        }finally{ticket.finished();}
    }

    private void finishCatalogProgress(RequestScope.Ticket ticket,LinearLayout box){
        if(catalogLoad==ticket){
            box.removeView(catalogBar);
            catalogLoad=null;
            catalogBar=null;
        }
    }

    private void displayLibraryCatalog(RequestScope.Ticket ticket,LinearLayout box,JSONObject data){
        if(!alive)return;
        try{
            library.useCatalog(data);
            libraryData=data;
            catalogOrigin=ticket.origin.cacheKey();
            if(libraryShown&&libraryPage==box)libraryContents(data.getJSONArray("toc"));
        }catch(JSONException error){libraryLabel(box,error.getMessage(),16);}
    }

    private void discoverServerAdditions(ServerOrigin origin){
        if(origin==null||!origin.usesPrivateWire())return;
        String key=origin.cacheKey();
        if(key.equals(additionsOrigin)||additionsLoad!=null)return;
        additionsOrigin=key;
        RequestScope.Ticket ticket=libraryRequests.begin(origin);
        additionsLoad=ticket;
        catalogNetwork.execute(()->{
            try{
                JSONArray additions=library.publicAdditions(ticket.origin,ticket);
                ui.post(()->libraryRequests.publish(ticket,()->{
                    if(additionsLoad==ticket)additionsLoad=null;
                    if(!alive||!ticket.origin.cacheKey().equals(catalogOrigin))return;
                    try{
                        library.addPublicWorks(additions);
                        libraryData=library.localCatalog();
                        libraryRootDirty=true;
                        refreshLibraryRootIfNeeded();
                    }catch(Exception error){
                        additionsOrigin="";
                        if(libraryShown&&libraryPage==libraryRootPage)
                            showFailure("Update library",error.getMessage());
                    }
                }));
            }catch(Exception error){
                ui.post(()->libraryRequests.publish(ticket,()->{
                    if(additionsLoad==ticket)additionsLoad=null;
                    additionsOrigin="";
                    if(alive&&libraryShown&&libraryPage==libraryRootPage)
                        showFailure("Load server titles",serverError(error));
                }));
            }finally{ticket.finished();}
        });
    }

    private void refreshLibraryRootIfNeeded(){
        if(!libraryRootDirty||libraryData==null||libraryRootPage==null||!libraryShown
                ||libraryPage!=libraryRootPage||!libraryTrail.isEmpty()||refreshLibraryRows==null)return;
        libraryRootDirty=false;
        refreshLibraryRows.run();
    }

    private void libraryContents(JSONArray nodes){
        // All UI mutations are on the Activity thread; response publication
        // keeps the immutable origin ticket until this runnable is enqueued.
        if(Looper.myLooper()!=Looper.getMainLooper()){ui.post(()->libraryContents(nodes));return;}
        if(!alive||!libraryShown)return;
        LinearLayout box=libraryPage;
        boolean rootListing=box==libraryRootPage;
        EditText query=new EditText(this);
        query.setSingleLine(true);
        query.setHint("Search English / Hebrew titles");
        query.setTextColor(Color.WHITE);
        query.setContentDescription("Search every catalog work by title");
        query.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_EXTRACT_UI
            |android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
        box.addView(query);
        ListView list=new ListView(this);
        box.addView(list,new LinearLayout.LayoutParams(-1,0,1));
        ArrayList<JSONObject> shown=new ArrayList<>();
        final int[] limit={200};
        Runnable render=()->{
            shown.clear();
            ArrayList<String> labels=new ArrayList<>();
            String term=query.getText().toString().trim().toLowerCase(Locale.ROOT);
            if(term.isEmpty()){
                JSONArray contents=rootListing&&libraryData!=null?libraryData.optJSONArray("toc"):nodes;
                if(contents==null)contents=nodes;
                for(int n=0;n<contents.length();n++){
                    JSONObject item=contents.optJSONObject(n);
                    if(item==null)continue;
                    shown.add(item);
                    labels.add(item.has("contents")?"▸ "+item.optString("category")+" · "+item.optString("heCategory")
                        :item.optString("title")+"\n"+item.optString("heTitle"));
                }
            }else{
                ArrayList<JSONObject> matches=new ArrayList<>();
                int exact=0;
                for(JSONObject work:library.works.values()){
                    String title=work.optString("title"),hebrew=work.optString("heTitle");
                    if(title.equalsIgnoreCase(term)||hebrew.equalsIgnoreCase(term)){
                        matches.add(exact++,work);
                    }else if((title+" "+hebrew+" "+work.optString("aliases")+" "+work.optString("heAliases"))
                            .toLowerCase(Locale.ROOT).contains(term)){
                        matches.add(work);
                    }
                }
                for(int n=0;n<Math.min(limit[0],matches.size());n++){
                    JSONObject work=matches.get(n);
                    shown.add(work);
                    labels.add(work.optString("title")+"\n"+work.optString("heTitle"));
                }
                if(matches.size()>limit[0]){
                    shown.add(null);
                    labels.add("Show more results ("+matches.size()+" matches)");
                }
            }
            list.setAdapter(new ArrayAdapter<String>(this,android.R.layout.simple_list_item_1,labels) {
                @Override public View getView(int position,View recycled,android.view.ViewGroup parent) {
                    JSONObject work=shown.get(position);
                    if(work==null) {
                        View row=super.getView(position,recycled instanceof TextView?recycled:null,parent);
                        palette.apply(row);
                        return row;
                    }
                    LinearLayout titles=recycled instanceof LinearLayout?(LinearLayout)recycled:bookTitleRow(16);
                    if(work.has("contents"))bindBookTitle(titles,work.optString("heCategory"),"▸ "+work.optString("category"));
                    else bindBookTitle(titles,work.optString("heTitle"),work.optString("title"));
                    return titles;
                }
            });
        };
        query.addTextChangedListener(new android.text.TextWatcher(){public void beforeTextChanged(CharSequence s,int start,int count,int after){}public void onTextChanged(CharSequence s,int start,int before,int count){limit[0]=200;render.run();}public void afterTextChanged(android.text.Editable e){}});
        list.setOnItemClickListener((p,v,n,id)->{
            JSONObject item=shown.get(n);
            if(item==null){limit[0]+=200;render.run();return;}
            if(item.has("contents")){
                libraryTrail.push(libraryPage);
                libraryBase(item.optString("category"),item.optString("heCategory"));
                libraryContents(item.optJSONArray("contents"));
            }else showWork(item.optString("title"));
        });
        if(rootListing)refreshLibraryRows=render;
        render.run();
    }
    private void showWork(String title){
        withMetadata(title,title,metadata->showWork(title,metadata));
    }

    private void showWork(String title,JSONObject metadata){
        try{
            JSONArray sections=metadata.getJSONArray("sections");
            if(sections.length()==1){
                openSection(metadata,0,1);
                return;
            }
            if(libraryPage!=null)libraryTrail.push(libraryPage);
            libraryShown=true;
            menuShown=false;
            LinearLayout box=libraryBase(null,"");
            updatePresentation();
            if(sections.length()==0){
                libraryLabel(box,"This work has no readable sections in the verified server catalog.",16);
                return;
            }
            GridView grid=new GridView(this);
            grid.setNumColumns(1);
            grid.setHorizontalSpacing(dp(8));
            grid.setVerticalSpacing(dp(8));
            grid.setStretchMode(GridView.STRETCH_COLUMN_WIDTH);
            grid.setGravity(android.view.Gravity.CENTER);
            grid.setPadding(dp(12),dp(8),dp(12),dp(8));
            grid.setClipToPadding(false);
            grid.setContentDescription("Chapters and daf for "+title);
            box.addView(grid,new LinearLayout.LayoutParams(-1,0,1));
            ArrayList<String> addresses=new ArrayList<>();
            for(int i=0;i<sections.length();i++){
                JSONObject section=sections.getJSONObject(i);
                String address=section.optString("address");
                if(address.isEmpty()){
                    String ref=section.optString("ref");
                    address=ref.substring(ref.lastIndexOf(' ')+1);
                }
                addresses.add(address);
            }
            grid.setAdapter(new ArrayAdapter<String>(this,android.R.layout.simple_list_item_1,addresses){
                @Override public View getView(int position,View recycled,ViewGroup parent){
                    TextView cell=(TextView)super.getView(position,recycled instanceof TextView?recycled:null,parent);
                    cell.setGravity(android.view.Gravity.CENTER);
                    cell.setTextSize(21);
                    cell.setMinHeight(dp(72));
                    cell.setSingleLine(true);
                    cell.setPadding(dp(4),dp(8),dp(4),dp(8));
                    cell.setContentDescription("Open "+title+" "+addresses.get(position));
                    palette.apply(cell);
                    return cell;
                }
            });
            grid.setOnItemClickListener((parent,view,position,id)->openSection(metadata,position,1));
        }catch(Exception error){showFailure("Open library work",error.getMessage());}
    }

    private void openReference(){
        String wanted=reference.getText().toString().trim();
        if(currentMetadata!=null){
            JSONArray sections=currentMetadata.optJSONArray("sections");
            for(int i=0;i<sections.length();i++){
                JSONObject section=sections.optJSONObject(i);
                if(section.optString("ref").equalsIgnoreCase(wanted)||section.optString("address").equalsIgnoreCase(wanted)){
                    openSection(currentMetadata,i,1);
                    return;
                }
            }
        }
        String match=null;
        String lower=wanted.toLowerCase(Locale.ROOT);
        for(String name:library.works.keySet()){
            String key=name.toLowerCase(Locale.ROOT);
            if((lower.equals(key)||lower.startsWith(key+" ")||lower.startsWith(key+", "))
                &&(match==null||name.length()>match.length()))match=name;
        }
        if(match==null){showFailure("Open reference","Choose the work and section in Library.");return;}
        final String title=match;
        withMetadata(title,wanted,metadata->{
            if(wanted.equalsIgnoreCase(title)){showWork(title,metadata);return;}
            JSONArray sections=metadata.getJSONArray("sections");
            for(int i=0;i<sections.length();i++){
                String ref=sections.getJSONObject(i).getString("ref");
                if(ref.equalsIgnoreCase(wanted)){openSection(metadata,i,1);return;}
                if(lower.startsWith(ref.toLowerCase(Locale.ROOT)+":")){
                    String tail=wanted.substring(ref.length()+1);
                    if(tail.matches("[0-9]+")){openSection(metadata,i,Integer.parseInt(tail));return;}
                }
            }
            throw new IOException("Choose an existing section or daf");
        });
    }
    private String editionPreference(String title,String slot){
        boolean publicEdition=activeWork!=null&&activeWork.optBoolean("public");
        return (publicEdition?"edition06."+activeWork.optString("origin")+".":"edition05.")+title+"."+slot;
    }

    private void updateEditionButtons(){
        editionPanel.setVisibility(currentMetadata==null?View.GONE:View.VISIBLE);
        String signature=catalogOrigin+"|"+activeBook+"|"+hebrewEdition+"|"+englishEdition;
        if(signature.equals(displayedEditions))return;
        displayedEditions=signature;
        updatingEditions=true;
        bindEdition(hebrewEditionChoice,"he",hebrewEdition);
        bindEdition(englishEditionChoice,"en",englishEdition);
        updatingEditions=false;
    }

    private void bindEdition(Spinner choice,String slot,String selected){
        ArrayList<String> labels=new ArrayList<>(),keys=new ArrayList<>();
        labels.add("Server default");keys.add("");
        JSONArray versions=activeWork==null?null:activeWork.optJSONArray("editions");
        if(versions!=null)for(int i=0;i<versions.length();i++){
            JSONObject version=versions.optJSONObject(i);
            if(!version.optString("slot").equals(slot))continue;
            if(slot.equals("en")&&!version.optString("actual").equals("en"))continue;
            String status=version.optString("status","");
            if(!status.equals("routable"))continue;
            labels.add(version.optString("edition"));
            keys.add(version.optString("key"));
        }
        ArrayAdapter<String> adapter=themedChoices(labels.toArray(new String[0]));
        choice.setOnItemSelectedListener(null);
        choice.setAdapter(adapter);
        choice.setSelection(Math.max(0,keys.indexOf(selected)));
        choice.setEnabled(currentMetadata!=null);
        String work=activeBook;
        onChoice(choice,()->{
            if(updatingEditions||currentMetadata==null||!activeBook.equals(work))return;
            int index=choice.getSelectedItemPosition();
            if(index<0)return;
            String next=keys.get(index);
            if(next.equals(slot.equals("he")?hebrewEdition:englishEdition))return;
            getPreferences(MODE_PRIVATE).edit().putString(editionPreference(work,slot),next).apply();
            openSection(currentMetadata,currentSection,currentParagraph,true);
        });
    }

    private void setLocation(JSONObject section,int index,int paragraph){
        long bytes=library.sectionBytes(currentMetadata,index);
        currentSectionSize=bytes>0?" · "+ProgressUnits.bytes(bytes):"";
        currentSection=index;
        currentParagraph=paragraph;
        String sectionTitle=section.optString("ref",activeBook);
        if(!sectionTitle.contentEquals(passageTitle.getText()))passageTitle.setText(sectionTitle);
        if(!chapter.hasFocus()||!menuShown)chapter.setText(section.optString("address"));
        if(!reference.hasFocus()||!menuShown)reference.setText(section.optString("ref"));
        if(!verse.hasFocus()||!menuShown)verse.setText(Integer.toString(paragraph));
        getPreferences(MODE_PRIVATE).edit().putString("libraryWork03",activeBook)
            .putString("libraryRef05",section.optString("ref")).putInt("librarySection03",index)
            .putInt("libraryParagraph03",paragraph).apply();
    }

    private void openSection(JSONObject metadata,int index,int paragraph){
        openSection(metadata,index,paragraph,false);
    }

    private void openSection(JSONObject metadata,int index,int paragraph,boolean keepMenu){
        try{
            if(paragraph<1)throw new IOException("Enter a positive verse number");
            JSONObject entry=metadata.getJSONArray("sections").getJSONObject(index);
            String title=metadata.getString("title"),ref=entry.getString("ref");
            final ServerOrigin origin=selectedServer();
            finishTypeResize();
            activeBook=title;
            activeWork=metadata.optBoolean("public")?metadata:library.works.get(title);
            hebrewEdition=getPreferences(MODE_PRIVATE).getString(editionPreference(title,"he"),"");
            englishEdition=getPreferences(MODE_PRIVATE).getString(editionPreference(title,"en"),"");
            String address=entry.getString("address");
            int chapterNumber=address.matches("[0-9]{1,4}")?Integer.parseInt(address):0;
            JSONObject compiled=ref.equals(title+" "+chapterNumber)?chosen(title,chapterNumber):null;
            final boolean useLegacy=!metadata.optBoolean("public")&&compiled!=null&&hebrewEdition.isEmpty()&&englishEdition.isEmpty();
            legacyReading=useLegacy;
            String he=hebrewEdition,en=englishEdition;
            currentMetadata=metadata;
            books.setVisibility(View.GONE);
            haveReading=true;
            bindBookTitle(readerTitle,hebrewTitle(title),title);
            chapter.setInputType(InputType.TYPE_CLASS_TEXT);
            chapter.setContentDescription("Chapter, section or daf");
            chapter.clearFocus();
            reference.clearFocus();
            verse.clearFocus();
            setLocation(entry,index,paragraph);
            updateEditionButtons();
            ((android.view.inputmethod.InputMethodManager)getSystemService(INPUT_METHOD_SERVICE)).hideSoftInputFromWindow(verse.getWindowToken(),0);
            if(!keepMenu)showReader();
            printPanel.removeAllViews();
            printPanel.setVisibility(View.GONE);

            adjacentRequests.cancel();
            fetchingAdjacent=false;
            retryAdjacent=0;
            readingSpeed=0;
            scrollDirection=1;
            final RequestScope.Ticket ticket=requests.begin(origin);
            JSONArray parts=entry.optJSONArray("parts");
            if(parts!=null)ticket.measured("text parts",0,parts.length(),0,library.sectionBytes(metadata,index),0);
            commentaryShown=false;
            beginCommentary(ticket,ref);
            showFootnote(null);
            showLoading(ref,null);
            nativeBegin(ticket.generation);
            lastStatus="";
            status.setText("Loading requested section…");
            network.execute(()->{
                try{
                    if(ticket.canceled())return;
                    long started=SystemClock.elapsedRealtime();
                    byte[] body=useLegacy?library.legacy(origin,compiled,ticket):
                        library.fetchEditionPair(origin,metadata,index,he,en,ticket);
                    long ready=SystemClock.elapsedRealtime();
                    if(useLegacy||!metadata.optBoolean("public"))ticket.measured("passages",1,1,body.length);
                    requests.publish(ticket,()->{
                        if(!alive)return;
                        if(useLegacy)nativeLoad(body,title,chapterNumber,paragraph,ticket.generation,ready,ready-started);
                        else nativeLoadLibrary(body,paragraph,ticket.generation,ready,ready-started);
                    });
                }catch(Exception error){
                    requests.publish(ticket,()->{if(alive)nativeError(ticket.generation,serverError(error));});
                }finally{ticket.finished();}
            });
        }catch(Exception error){showFailure("Open section",error.getMessage());}
    }

    private void followScroll(JSONObject stats)throws Exception{
        final RequestScope.Ticket base=baseTicket;
        if(libraryShown||menuShown||currentMetadata==null||!requests.isCurrent(base))return;
        if(stats.optInt("generation",-1)!=base.generation)return;
        final JSONObject bounds=stats.optJSONObject("window");
        if(bounds==null)return;
        int current=bounds.getInt("current"),paragraph=bounds.optInt("paragraph",1);
        final JSONObject metadata=currentMetadata;
        int index=legacyReading?LibraryRepository.sectionIndex(metadata,activeBook+" "+current):current-1;
        JSONArray sections=metadata.getJSONArray("sections");
        if(index>=0&&index<sections.length()&&(index!=currentSection||paragraph!=currentParagraph)){
            JSONObject location=sections.getJSONObject(index);
            if(index!=currentSection)beginCommentary(base,location.getString("ref"));
            setLocation(location,index,paragraph);
        }
        long now=SystemClock.elapsedRealtime();
        if(fetchingAdjacent||now<retryAdjacent)return;
        final float screen=Math.max(dp(200),surface.getHeight());
        final float speed=now-lastScrollMotion<550?readingSpeed:0;
        final boolean previous=scrollDirection<0;
        int firstVisible=bounds.getInt("first"),lastVisible=bounds.getInt("last");
        int free=6-(lastVisible-firstVisible+1);
        int passed=previous?lastVisible-current:current-firstVisible;
        int count=Math.min(AdjacentPolicy.sections(speed,screen),Math.max(0,free+passed));
        if(count==0)return;
        double distance=previous?bounds.optDouble("before"):bounds.optDouble("after");
        if(!AdjacentPolicy.near(distance,screen,count))return;
        int first=previous?bounds.getInt("first")-1:bounds.getInt("last")+1;
        if(first<1||(!legacyReading&&first>sections.length()))return;
        if(legacyReading&&chosen(activeBook,first)==null)return;
        int[] chapters=new int[count];
        for(int j=0;j<count;j++)chapters[j]=first+(previous?-j:j);
        fetchAdjacent(base,metadata,activeBook,hebrewEdition,englishEdition,legacyReading,
            chapters,previous?first+1:first-1,false);
    }

    private void warmNeighbors(JSONObject info)throws Exception{
        RequestScope.Ticket base=baseTicket;
        if(libraryShown||menuShown||currentMetadata==null||!requests.isCurrent(base)
                ||fetchingAdjacent||neighborGeneration==base.generation)return;
        JSONObject window=info.optJSONObject("window");
        if(window==null||info.optInt("generation",-1)!=base.generation)return;
        int current=window.optInt("current");
        int count=legacyReading?Integer.MAX_VALUE:currentMetadata.getJSONArray("sections").length();
        int[] chapters=AdjacentPolicy.neighbors(current,count);
        neighborGeneration=base.generation;
        if(chapters.length>0)fetchAdjacent(base,currentMetadata,activeBook,hebrewEdition,englishEdition,
            legacyReading,chapters,current,true);
    }

    private void fetchAdjacent(RequestScope.Ticket base,JSONObject metadata,String title,
                               String he,String en,boolean legacy,int[] chapters,int current,boolean bothSides){
        fetchingAdjacent=true;
        RequestScope.Ticket ticket=adjacentRequests.beginPrefetch(base.origin);
        adjacentWorker.execute(()->{
            boolean failed=false;
            try{
                int slots=metadata.getJSONArray("sections").length();
                for(int n:chapters){
                    if(!requests.isCurrent(base)||ticket.canceled())break;
                    if(n<1||(!legacy&&n>slots)){
                        if(bothSides)continue;
                        break;
                    }
                    JSONObject compiled=legacy?chosen(title,n):null;
                    if(legacy&&compiled==null){
                        if(bothSides)continue;
                        break;
                    }
                    try{
                        byte[] body=legacy?library.legacy(ticket.origin,compiled,ticket):
                            library.fetchEditionPair(ticket.origin,metadata,n-1,he,en,ticket);
                        if(!alive||ticket.canceled()||!requests.isCurrent(base))break;
                        String queued=nativeExtend(body,legacy?title:"",n,n<current,base.generation);
                        if(!new JSONObject(queued).optBoolean("queued")&&!bothSides)break;
                    }catch(Exception error){
                        failed=true;
                        if(!bothSides)break;
                    }
                }
            }catch(Exception error){failed=true;}
            finally{
                ticket.finished();
                final boolean networkFailed=failed;
                ui.post(()->{
                    if(adjacentRequests.isCurrent(ticket)){
                        fetchingAdjacent=false;
                        retryAdjacent=SystemClock.elapsedRealtime()+(networkFailed?3500:700);
                        ui.removeCallbacks(retryPrefetch);
                        if(!networkFailed && foreground && !menuShown && !libraryShown)
                            ui.postDelayed(retryPrefetch,710);
                    }
                });
            }
        });
    }

    private void closeRenderedReader(){
        finishTypeResize();
        hideLoading();
        if(!haveReading)return;
        haveReading=false;
        endCommentaryLoad();
        embeddedNotes=false;
        showFootnote(null);
        readerOverlay.clearSelection();
        readerOverlay.reset();
        surface.cancelVerseTap();
        surface.stopFling();
        adjacentRequests.cancel();
        commentaryRequests.cancel();
        baseTicket=null;
        commentaryPending=false;
        fetchingAdjacent=false;
        commentaryLinks=new JSONArray();
        nativeClose(requests.invalidate());
        currentMetadata=null;
        activeWork=null;
        activeBook="";
        hebrewEdition="";
        englishEdition="";
        if(printPanel!=null){printPanel.removeAllViews();printPanel.setVisibility(View.GONE);}
    }

    @Override public void onBackPressed(){
        if(enrollmentDialog!=null&&enrollmentDialog.isShowing())return;
        if(openingWork!=null){cancelOpeningWork();return;}
        if(readerOverlay.clearSelection())return;
        if(menuShown){backInMenu();return;}
        if(openFootnote!=null){nativeDismissFootnote();showFootnote(null);return;}
        if(libraryShown){popLibrary();return;}
        closeRenderedReader();
        openLibraryHistory();
    }

    private void addServerControls(LinearLayout box){
        addressSettings=new ReaderAddressSettings(this,readerAccess,serverChecks,false,()->{
            if(!alive)return;
            if(updates!=null)updates.addressChanged();
            addressSettings.refreshEnrollment();
            serverStatus.setText(serverLabel());
            serverChanged();
            showMenuSection(Section.NETWORK);
        });
        addressSettings.setVisibility(View.VISIBLE);
        box.addView(addressSettings);
    }

    private void beginCommentary(RequestScope.Ticket ticket,String ref){
        commentaryRequests.cancel();
        endCommentaryLoad();
        commentaryFailed=false;
        baseTicket=ticket;
        baseReference=ref;
        commentaryLinks=new JSONArray();
        commentaryPending=true;
        commentaryState="Commentary will load after the passage.";
        commentarySelected=new HashSet<>(getPreferences(MODE_PRIVATE).getStringSet(commentaryKey(ticket.origin),Collections.emptySet()));
    }
    private String commentaryKey(ServerOrigin origin){try{byte[] b=java.security.MessageDigest.getInstance("SHA-256").digest(origin.address.getBytes("UTF-8"));StringBuilder h=new StringBuilder();for(byte x:b)h.append(String.format(Locale.ROOT,"%02x",x&255));return "commentary04_"+h;}catch(Exception e){throw new IllegalStateException(e);}}
    private final Runnable revealCommentary=()->{
        if(!foreground||commentaryLoad==null||libraryShown||menuShown||waitingForText||openingWork!=null
            ||openFootnote!=null)return;
        commentaryBar.setVisibility(View.VISIBLE);
        updateConnectionDiagnostics();
    };

    private RequestScope.Ticket startCommentaryLoad(RequestScope.Ticket base){
        endCommentaryLoad();
        commentaryFailed=false;
        commentaryLoad=commentaryRequests.begin(base.origin);
        // Fast cached lookups never flash over the passage.
        ui.postDelayed(revealCommentary,280);
        refreshCommentary();
        return commentaryLoad;
    }

    private void endCommentaryLoad(){
        ui.removeCallbacks(revealCommentary);
        commentaryLoad=null;
        if(commentaryBar!=null)commentaryBar.setVisibility(View.GONE);
        if(menuCommentaryBar!=null)menuCommentaryBar.setVisibility(View.GONE);
    }

    private void commentaryFailed(RequestScope.Ticket ticket,Exception error){
        ui.post(()->commentaryRequests.publish(ticket,()->{
            if(!alive||ticket!=commentaryLoad)return;
            endCommentaryLoad();
            commentaryFailed=true;
            commentaryState="Commentary unavailable. "+serverError(error);
            refreshCommentary();
        }));
    }

    private void discoverCommentary(){
        final RequestScope.Ticket base=baseTicket;
        if(base==null||!requests.isCurrent(base))return;
        final String ref=baseReference;
        commentaryState="Loading commentary…";
        RequestScope.Ticket ticket=startCommentaryLoad(base);
        commentaryNetwork.execute(()->{
            try{
                JSONArray links=new CommentaryRepository(library).discover(ticket.origin,ref,ticket);
                ui.post(()->commentaryRequests.publish(ticket,()->{
                    if(!alive||!requests.isCurrent(base)||ticket!=commentaryLoad)return;
                    endCommentaryLoad();
                    commentaryLinks=links;
                    commentaryState=links.length()==0?"No linked commentary for this passage.":"";
                    refreshCommentary();
                    fetchCommentary();
                }));
            }catch(Exception error){commentaryFailed(ticket,error);}
            finally{ticket.finished();}
        });
    }

    private void fetchCommentary(){
        final RequestScope.Ticket base=baseTicket;
        if(base==null||!requests.isCurrent(base))return;
        final JSONArray links=commentaryLinks;
        final Set<String> selected=new HashSet<>(commentarySelected);
        commentaryRequests.cancel();
        endCommentaryLoad();
        if(selected.isEmpty()||links.length()==0){
            // A newly loaded base page is already empty. Only clear a prior selection.
            if(commentaryShown){nativeCommentary(base.generation,new byte[]{91,93});commentaryShown=false;}
            return;
        }
        RequestScope.Ticket ticket=startCommentaryLoad(base);
        commentaryNetwork.execute(()->{
            try{
                byte[] snapshot=new CommentaryRepository(library).fetch(ticket.origin,links,selected,ticket);
                ui.post(()->commentaryRequests.publish(ticket,()->{
                    if(!alive||!requests.isCurrent(base)||ticket!=commentaryLoad)return;
                    endCommentaryLoad();
                    nativeCommentary(base.generation,snapshot);
                    commentaryShown=true;
                    refreshCommentary();
                }));
            }catch(Exception error){commentaryFailed(ticket,error);}
            finally{ticket.finished();}
        });
    }
    private void saveCommentary(){if(baseTicket!=null){getPreferences(MODE_PRIVATE).edit().putStringSet(commentaryKey(baseTicket.origin),new HashSet<>(commentarySelected)).apply();fetchCommentary();}}
    private void toggleCommentary(){
        boolean show=commentaryPanel.getVisibility()!=View.VISIBLE;
        commentaryPanel.setVisibility(show?View.VISIBLE:View.GONE);
        if(show)refreshCommentary();
    }

    private void refreshCommentary(){
        if(commentaryPanel.getVisibility()!=View.VISIBLE)return;
        commentaryPanel.removeAllViews();
        menuCommentaryBar=null;
        if(commentaryLoad!=null){
            menuCommentaryBar=new LoadBar(this);
            menuCommentaryBar.update("Loading commentary…",commentaryLoad,readerAccess);
            commentaryPanel.addView(menuCommentaryBar,new LinearLayout.LayoutParams(-1,-2));
            palette.apply(menuCommentaryBar);
        }
        if(commentaryFailed)commentaryPanel.addView(button("Retry commentary",this::discoverCommentary));
        if(embeddedNotes){
            CheckBox notes=new CheckBox(this);
            notes.setText("Ben’s notes");
            notes.setChecked(getPreferences(MODE_PRIVATE).getBoolean("embeddedNotesOn",true));
            notes.setOnCheckedChangeListener((button,enabled)->{
                getPreferences(MODE_PRIVATE).edit().putBoolean("embeddedNotesOn",enabled).apply();
                nativeEmbeddedNotes(enabled);
            });
            commentaryPanel.addView(notes);
        }
        if(!haveReading||!commentaryState.isEmpty())settingLabel(commentaryPanel,haveReading?commentaryState:"Open a passage to see its commentary.");
        TreeSet<String> sources=new TreeSet<>();
        for(int i=0;i<commentaryLinks.length();i++)sources.add(commentaryLinks.optJSONObject(i).optString("index_title"));
        for(String source:sources){
            CheckBox toggle=new CheckBox(this);
            toggle.setText(source);
            toggle.setChecked(commentarySelected.contains(source));
            toggle.setOnCheckedChangeListener((button,enabled)->{
                if(enabled)commentarySelected.add(source);else commentarySelected.remove(source);
                saveCommentary();
            });
            commentaryPanel.addView(toggle);
        }
    }

    private void copy(int track){copyText(nativeCopy(track),track);}
    private void copyText(String text,int track){
        if(text==null||text.isEmpty()){Toast.makeText(this,"Nothing to copy in this column",Toast.LENGTH_SHORT).show();return;}
        try{
            ClipboardManager clipboard=getSystemService(ClipboardManager.class);
            if(clipboard==null)throw new IllegalStateException("Clipboard unavailable");
            clipboard.setPrimaryClip(ClipData.newPlainText("Private reader",text));
            Toast.makeText(this,"Copied "+(track==0?"Hebrew":track==1||track==3?"transliteration":"English"),Toast.LENGTH_SHORT).show();
        }catch(RuntimeException unavailable){Toast.makeText(this,"Text could not be copied.",Toast.LENGTH_SHORT).show();}
    }

    private void showFailure(String title,String detail){
        String message=detail==null||detail.trim().isEmpty()?"The operation failed.":detail;
        LinearLayout body=new LinearLayout(this);
        body.setOrientation(LinearLayout.VERTICAL);
        body.setPadding(dp(20),dp(12),dp(20),dp(8));
        TextView text=new TextView(this);
        text.setText(message);
        text.setTextSize(16);
        text.setTextIsSelectable(true);
        body.addView(text,new LinearLayout.LayoutParams(-1,-2));
        Button copy=ClipboardActionButton.copy(this,"Copy error",()->copyFailure(message));
        body.addView(copy,new LinearLayout.LayoutParams(-1,-2));
        palette.apply(body);
        dialog().setTitle(title).setView(body).setPositiveButton("Close",null).show();
    }

    private void copyFailure(String message){
        try{
            ClipboardManager clipboard=getSystemService(ClipboardManager.class);
            if(clipboard==null)throw new IllegalStateException("Clipboard unavailable");
            clipboard.setPrimaryClip(ClipData.newPlainText("Private Reader error",message));
            Toast.makeText(this,"Error copied.",Toast.LENGTH_SHORT).show();
        }catch(RuntimeException unavailable){Toast.makeText(this,"Error could not be copied.",Toast.LENGTH_SHORT).show();}
    }
    private Button logToggle;

    private void addAppLog(LinearLayout box){
        logToggle=button("Full debug log ▸",()->{
            if(detailsText.getVisibility()==View.VISIBLE){collapseAppLog();return;}
            detailsText.setText(appLog());
            detailsText.setVisibility(View.VISIBLE);
            logToggle.setText("Full debug log ▾");
            logToggle.setContentDescription("Full debug log, expanded");
            menuPane.reveal(logToggle);
        });
        logToggle.setAllCaps(false);
        logToggle.setContentDescription("Full debug log, collapsed");
        box.addView(logToggle,new LinearLayout.LayoutParams(-1,-2));
        Button copy=ClipboardActionButton.copy(this,"Copy app log",this::copyAppLog);
        box.addView(copy,new LinearLayout.LayoutParams(-1,-2));
        detailsText=settingLabel(box,"");
        detailsText.setTextSize(12);
        detailsText.setTypeface(android.graphics.Typeface.MONOSPACE);
        detailsText.setTextIsSelectable(true);
        detailsText.setVisibility(View.GONE);
    }

    private void collapseAppLog(){
        if(detailsText==null||detailsText.getVisibility()!=View.VISIBLE)return;
        detailsText.setText("");
        detailsText.setVisibility(View.GONE);
        logToggle.setText("Full debug log ▸");
        logToggle.setContentDescription("Full debug log, collapsed");
    }

    private void addUpdateSettings(LinearLayout box){
        TextView updateStatus=ReaderMenu.status(box,"Update status","");
        updateStatus.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        ProgressBar updateBar=new ProgressBar(this,null,android.R.attr.progressBarStyleHorizontal);
        updateBar.setMax(100);
        updateBar.setVisibility(View.GONE);
        box.addView(updateBar,new LinearLayout.LayoutParams(-1,dp(12)));
        SettingsCheckRow automatic=new SettingsCheckRow(this,"Automatic updates",updates.automatic(),
            (view,enabled)->updates.automatic(enabled));
        box.addView(automatic,new LinearLayout.LayoutParams(-1,dp(56)));
        Button action=button("Download update",()->updates.action(this));
        menuButtons(box,button("Check for updates",updates::checkNow));
        box.addView(action,new LinearLayout.LayoutParams(-1,-2));
        refreshUpdates=()->{
            updateStatus.setText(updates.status());
            updateBar.setVisibility(updates.progressVisible()?View.VISIBLE:View.GONE);
            updateBar.setProgress(updates.progressPercent());
            action.setVisibility(updates.available()?View.VISIBLE:View.GONE);
            action.setText(updates.ready()?"Install update":"Download update");
        };
        updates.observe(refreshUpdates);
    }

    private void updateConnectionDiagnostics(){
        ui.removeCallbacks(connectionRefresh);
        if(!alive||!foreground)return;
        boolean startupVisible=startupConnection!=null&&startupConnection.isShown();
        boolean advancedVisible=menuShown&&advancedConnection!=null&&advancedConnection.isShown();
        RequestScope.Ticket opening=openingWork!=null?openingWork:
            (waitingForText&&!menuShown&&!libraryShown?baseTicket:null);
        boolean catalog=catalogLoad!=null&&!catalogLoad.canceled()&&catalogBar.isShown()&&libraryShown&&!menuShown;
        boolean links=commentaryLoad!=null&&(commentaryBar.isShown()
            ||(menuShown&&menuCommentaryBar!=null&&menuCommentaryBar.isShown()));
        if(!startupVisible&&!advancedVisible&&opening==null&&!catalog&&!links)return;
        readerAccess.pollProgress();
        if(opening!=null){
            String label=openingWork!=null?"Loading book…":"Loading text…";
            if(opening.progress.total>0&&opening.progress.done==opening.progress.total)
                label=openingWork!=null?"Preparing book…":"Rendering text…";
            else if(opening.origin.usesPrivateWire())label+="\n"+readerAccess.readProgress(opening);
            loadingBar.update(label,opening,readerAccess);
        }
        if(catalog)catalogBar.update(catalogLoad.progress.done==catalogLoad.progress.total?
            "Preparing library…":libraryData!=null?"Refreshing catalog…":"Loading catalog…",catalogLoad,readerAccess);
        if(links){
            if(commentaryBar.isShown())commentaryBar.update("Loading commentary…",commentaryLoad,readerAccess);
            if(menuCommentaryBar!=null&&menuCommentaryBar.isShown())
                menuCommentaryBar.update("Loading commentary…",commentaryLoad,readerAccess);
        }
        // Local snapshots only. No packets, new connections, or timers while idle.
        if(opening!=null||catalog||links){
            ui.removeCallbacks(connectionRefresh);
            ui.postDelayed(connectionRefresh,200);
        }
        if(!startupVisible&&!advancedVisible)return;
        ReaderConnectionStatus.Snapshot state=connectionStatus.snapshot();
        if(startupVisible)startupConnection.update(state,palette,true);
        if(advancedVisible){
            advancedConnection.update(state,palette,true);
            updateConnectionRouteStatus();
        }
        if(opening!=null||catalog||links)return;
        for(int progress:state.progress){
            if(progress==ReaderConnectionStatus.WORKING){
                ui.postDelayed(connectionRefresh,400);
                break;
            }
        }
    }

    private void updateConnectionRouteStatus(){
        if(connectionRouteStatus==null)return;
        String access=readerAccess.enrollmentStatus();
        String enrollment=access.isEmpty()?"Checking…":Character.toUpperCase(access.charAt(0))+access.substring(1);
        if(!enrollment.contentEquals(enrollmentStatus.getText()))enrollmentStatus.setText(enrollment);
        String label=readerAccess.statusText();
        if(!label.contentEquals(connectionRouteStatus.getText()))connectionRouteStatus.setText(label);
    }

    private String appLog(){
        // Each section is independent so a failed transport or EGL setup
        // cannot prevent a report. Never expose nativeStats or raw exceptions.
        StringBuilder out=new StringBuilder(8192);
        try{
            WireReaderAccess.Settings selected=readerAccess.settings();
            boolean paired=!selected.hubId.isEmpty();
            PackageInfo app=getPackageManager().getPackageInfo(getPackageName(),0);
            AndroidConnectionDiagnostics network=readerAccess.diagnostics();
            out.append(ConnectionDiagnosticsFormatter.format(connectionStatus.snapshot(),diagnosticsUtcNow(),
                app.versionName==null?"unknown":app.versionName,app.versionCode,
                paired?"paired private WireGuard":"paired not configured",network.activeNetwork(),
                paired?readerAccess.statusText():"",android.os.Build.VERSION.SDK_INT,network.history(),
                readerAccess.nativeDiagnostics()));
        }catch(Exception|LinkageError ignored){
            out.append("Private Reader app log\nConnection details unavailable\n");
        }
        out.append('\n');
        try{out.append(readerAccess.trafficSummary());}
        catch(Exception|LinkageError ignored){out.append("WireGuard counters unavailable\n");}
        try{out.append(power.report(this));}
        catch(Exception|LinkageError ignored){out.append("Power status unavailable\n");}
        try{out.append(nativeRenderLog());}
        catch(Exception|LinkageError ignored){out.append("GPU status unavailable\n");}
        return out.toString();
    }

    // One shot via Android's existing protected activity dump. No listener,
    // background polling or logcat stream. Use the same redacted report as Copy.
    @Override public void dump(String prefix,java.io.FileDescriptor fd,
                               java.io.PrintWriter writer,String[] args){
        if(args!=null&&args.length==1&&"--reader-debug".equals(args[0])){
            writer.print(appLog());
            writer.flush();
            return;
        }
        super.dump(prefix,fd,writer,args);
    }

    private void copyAppLog(){
        try{
            String diagnostics=appLog();
            if(detailsText!=null&&detailsText.getVisibility()==View.VISIBLE)detailsText.setText(diagnostics);
            ClipboardManager clipboard=getSystemService(ClipboardManager.class);
            if(clipboard==null)throw new IOException("Clipboard unavailable");
            clipboard.setPrimaryClip(ClipData.newPlainText("Private Reader app log",diagnostics));
            Toast.makeText(this,"App log copied.",Toast.LENGTH_SHORT).show();
        }catch(Exception error){
            Toast.makeText(this,"App log could not be copied.",Toast.LENGTH_SHORT).show();
        }
    }

    private String diagnosticsUtcNow(){
        java.text.SimpleDateFormat format=new java.text.SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss'Z'",Locale.ROOT);
        format.setTimeZone(TimeZone.getTimeZone("UTC"));
        return format.format(new Date());
    }

    @Override public void onConfigurationChanged(Configuration configuration){
        super.onConfigurationChanged(configuration);
        if(root==null||page==null)return;
        finishLivePagePreview();
        root.requestApplyInsets();
        root.requestLayout();
        page.requestLayout();
        root.post(()->{
            if(!alive)return;
            observeDisplayRotation();
            updateViewport();
            if(openFootnote!=null){
                JSONArray note=openFootnote;
                openFootnote=null;
                showFootnote(note);
            }
            if(libraryPage!=null)libraryPage.requestLayout();
            if(menuPane!=null)menuPane.requestLayout();
        });
    }

    @Override protected void onResume(){
        super.onResume();
        if(readerAccess!=null)readerAccess.networkChanged();
        updateEnrollmentPrompt();
    }

    @Override protected void onPause(){
        finishTypeResize();
        super.onPause();
    }

    @Override protected void onDestroy(){alive=false;if(enrollmentDialog!=null)enrollmentDialog.dismiss();commentaryRequests.cancel();commentaryNetwork.shutdownNow();adjacentRequests.cancel();adjacentWorker.shutdownNow();surface.stopFling();closeRenderedReader();requests.cancel();libraryRequests.cancel();workRequests.cancel();serverVerification.cancel();ui.removeCallbacks(readStatus);ui.removeCallbacks(connectionRefresh);ui.removeCallbacks(retryPrefetch);network.shutdownNow();catalogNetwork.shutdownNow();serverChecks.shutdownNow();for(PrintController controller:printControllers)controller.close();super.onDestroy();}

    private final class ReaderOverlay extends View {
        private final Paint paint=new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Runnable idle=this::fadeBar;
        private final float[] handles={Float.NaN,Float.NaN};
        private float progress,visibleFraction=1f,opacity,grab;
        private int drag;
        private ValueAnimator fade;
        private ActionMode selection;

        ReaderOverlay(){
            super(MainActivity.this);
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        }

        void update(JSONObject state){
            float before=progress,oldFraction=visibleFraction;
            JSONArray scroll=state.optJSONArray("scroll_progress");
            if(!seeking()){
                progress=scroll==null?0f:(float)scroll.optDouble(0,0);
                visibleFraction=scroll==null?1f:(float)scroll.optDouble(1,1);
            }
            JSONArray current=state.optJSONArray("selection_handles");
            boolean changed=false;
            for(int side=0;side<2;side++){
                float next=current==null?Float.NaN:(float)current.optDouble(side,Double.NaN);
                changed|=Float.compare(handles[side],next)!=0;
                handles[side]=next;
            }
            if(changed&&selection!=null)selection.invalidateContentRect();
            if(changed||opacity>0f&&(before!=progress||oldFraction!=visibleFraction)){
                power.overlayInvalidated();
                invalidate();
            }
        }

        void reset(){
            removeCallbacks(idle);
            if(fade!=null)fade.cancel();
            drag=0;
            opacity=0;
            progress=0;
            visibleFraction=1;
            handles[0]=handles[1]=Float.NaN;
            invalidate();
        }

        boolean seeking(){return drag==3;}

        void showBar(){
            if(fade!=null)fade.cancel();
            opacity=1f;
            removeCallbacks(idle);
            if(!seeking())postDelayed(idle,1100);
            invalidate();
        }

        private void fadeBar(){
            fade=ValueAnimator.ofFloat(opacity,0);
            fade.setDuration(220);
            fade.addUpdateListener(animation->{opacity=(Float)animation.getAnimatedValue();invalidate();});
            fade.start();
        }

        private float railHeight(){return Math.max(0,getHeight()-dp(20));}
        private float thumbHeight(){return Math.min(railHeight(),Math.max(dp(34),railHeight()*visibleFraction));}
        private float thumbTop(){return dp(10)+progress*(railHeight()-thumbHeight());}
        private float handleX(int side){return side==0?dp(17):getWidth()-dp(29);}

        @Override protected void onDraw(Canvas canvas){
            if(visibleFraction<1f&&opacity>0){
                float x=getWidth()-dp(11),top=thumbTop();
                paint.setColor(palette.track);
                paint.setAlpha((int)(140*opacity));
                canvas.drawRoundRect(x,dp(10),x+dp(4),getHeight()-dp(10),dp(2),dp(2),paint);
                paint.setColor(palette.ink);
                paint.setAlpha((int)(225*opacity));
                canvas.drawRoundRect(x-dp(1),top,x+dp(5),top+thumbHeight(),dp(3),dp(3),paint);
            }
            if(selection!=null){
                paint.setColor(palette.ink);
                for(int side=0;side<2;side++)if(Float.isFinite(handles[side])){
                    float y=Math.max(dp(10),Math.min(getHeight()-dp(10),handles[side]));
                    canvas.drawCircle(handleX(side),y,dp(8),paint);
                }
            }
        }

        @Override public boolean onTouchEvent(MotionEvent event){
            float x=event.getX(),y=event.getY();
            switch(event.getActionMasked()){
                case MotionEvent.ACTION_DOWN:
                    if(selection!=null)for(int side=0;side<2;side++){
                        if(Float.isFinite(handles[side])&&Math.abs(handleX(side)-x)<=dp(24)&&Math.abs(handles[side]-y)<=dp(25)){
                            drag=side+1;
                            break;
                        }
                    }
                    if(drag==0&&opacity>0&&visibleFraction<1f&&x>=getWidth()-dp(24)
                        &&y>=thumbTop()-dp(8)&&y<=thumbTop()+thumbHeight()+dp(8)){
                        drag=3;
                        grab=y-thumbTop();
                        showBar();
                    }
                    if(drag==0)return false;
                    tripleTap.reset();
                    surface.cancelVerseTap();
                    surface.stopFling();
                    getParent().requestDisallowInterceptTouchEvent(true);
                    return true;
                case MotionEvent.ACTION_MOVE:
                    if(seeking()){
                        float next=Math.max(0f,Math.min(1f,(y-grab-dp(10))/Math.max(1f,railHeight()-thumbHeight())));
                        scrollDirection=next>=progress?1:-1;
                        progress=next;
                        nativeSeek(progress);
                        invalidate();
                    }else if(drag!=0){
                        nativeSelection(drag,x,Math.max(0f,Math.min(y,getHeight()-1f)));
                    }
                    return drag!=0;
                case MotionEvent.ACTION_CANCEL:
                case MotionEvent.ACTION_UP:
                    if(drag==0)return false;
                    boolean releasedBar=seeking();
                    drag=0;
                    if(releasedBar){
                        showBar();
                        readingSpeed=getHeight()*2f;
                        lastScrollMotion=SystemClock.elapsedRealtime();
                    }
                    getParent().requestDisallowInterceptTouchEvent(false);
                    return true;
                default:
                    return drag!=0;
            }
        }

        void select(float x,float y){
            nativeSelection(0,x,y);
            if(selection!=null)return;
            selection=startActionMode(new ActionMode.Callback2(){
                @Override public boolean onCreateActionMode(ActionMode mode,Menu menu){
                    menu.add(android.R.string.copy).setShowAsAction(MenuItem.SHOW_AS_ACTION_ALWAYS);
                    return true;
                }
                @Override public boolean onPrepareActionMode(ActionMode mode,Menu menu){return false;}
                @Override public boolean onActionItemClicked(ActionMode mode,MenuItem item){
                    String copied=nativeCopySelection();
                    if(!copied.isEmpty())((ClipboardManager)getSystemService(CLIPBOARD_SERVICE)).setPrimaryClip(ClipData.newPlainText("Private reader",copied));
                    mode.finish();
                    return true;
                }
                @Override public void onDestroyActionMode(ActionMode mode){
                    selection=null;
                    nativeSelection(-1,0,0);
                    invalidate();
                }
                @Override public void onGetContentRect(ActionMode mode,View view,Rect out){
                    int top=Float.isFinite(handles[0])?(int)handles[0]:(int)y;
                    int bottom=Float.isFinite(handles[1])?(int)handles[1]:top+dp(18);
                    out.set(dp(24),top,getWidth()-dp(28),Math.max(top+1,bottom));
                }
            },ActionMode.TYPE_FLOATING);
            if(selection==null)nativeSelection(-1,0,0);
        }

        boolean clearSelection(){
            if(selection==null)return false;
            selection.finish();
            return true;
        }
    }

    private final class ReaderSurface extends SurfaceView implements SurfaceHolder.Callback {
        private float lastY,startY,pinchSize,pinchFocus;
        private Runnable verseTap;
        private long lastEvent;
        private boolean dragging,multi,attached,held;
        private float downX,downY;
        private final Runnable hold=()->{
            if(!haveReading||menuShown||libraryShown||multi||dragging)return;
            held=true;
            tripleTap.reset();
            readerOverlay.select(downX,downY);
            performHapticFeedback(android.view.HapticFeedbackConstants.LONG_PRESS);
        };
        private VelocityTracker velocity;
        private final android.view.ScaleGestureDetector scale;
        private final FlingMotion fling;
        private int focused=-1;

        ReaderSurface(){
            super(MainActivity.this);
            fling=new FlingMotion(this,(delta,speed)->move(delta,speed));
            scale=new android.view.ScaleGestureDetector(MainActivity.this,
                new android.view.ScaleGestureDetector.SimpleOnScaleGestureListener(){
                    @Override public boolean onScaleBegin(android.view.ScaleGestureDetector detector){
                        multi=true;
                        dragging=true;
                        stopFling();
                        pinchSize=typeSp;
                        pinchFocus=detector.getFocusY();
                        return true;
                    }
                    @Override public boolean onScale(android.view.ScaleGestureDetector detector){
                        pinchSize=Math.max(8f,Math.min(64f,pinchSize*detector.getScaleFactor()));
                        pinchFocus=detector.getFocusY();
                        float size=Math.round(pinchSize*2f)/2f;
                        if(size!=typeSp){
                            typeSp=size;
                            previewTypeResize(pinchFocus);
                        }
                        return true;
                    }
                    @Override public void onScaleEnd(android.view.ScaleGestureDetector detector){
                        finishTypeResize();
                        saveTypeSize();
                    }
                });
            scale.setQuickScaleEnabled(false);
            getHolder().addCallback(this);
            setFocusable(true);
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_YES);
            setContentDescription("Private Reader. Pinch to resize text within the columns. Flick to scroll.");
        }

        void stopFling(){finishTypeResize();fling.stop();readingSpeed=0;}

        void cancelVerseTap(){
            removeCallbacks(hold);
            if(verseTap!=null)removeCallbacks(verseTap);
            verseTap=null;
        }

        private void scheduleVerseTap(float x,float y){
            cancelVerseTap();
            verseTap=()->{
                verseTap=null;
                if(haveReading&&!menuShown&&!libraryShown)nativeTapAt(x,y);
            };
            postDelayed(verseTap,TripleTap.MAX_GAP_MS);
        }

        private void move(float delta,float speed){
            if(delta==0)return;
            finishTypeResize();
            scrollDirection=delta>0?1:-1;
            readingSpeed=Math.max(0f,speed);
            lastScrollMotion=SystemClock.elapsedRealtime();
            nativeScroll(delta);
            readerOverlay.showBar();
        }

        public void surfaceCreated(SurfaceHolder holder){}
        public void surfaceChanged(SurfaceHolder holder,int format,int width,int height){
            finishTypeResize();
            if(attached)nativeResize(width,height,false);
            else{
                attached=true;
                nativeAttach(holder.getSurface(),width,height,getResources().getDisplayMetrics().density,typePixels());
            }
            updateViewport();
            if(foreground)observeWindowRotation();
            if(rotationNeedsRedraw)postOnAnimation(redrawAfterRotation);
        }
        boolean redrawForRotation(){
            if(!attached)return false;
            Rect frame=getHolder().getSurfaceFrame();
            if(frame.isEmpty())return false;
            nativeResize(frame.width(),frame.height(),true);
            return true;
        }
        public void surfaceDestroyed(SurfaceHolder holder){
            finishTypeResize();
            attached=false;
            stopFling();
            nativeDetach();
        }

        @Override public boolean onTouchEvent(MotionEvent event){
            int action=event.getActionMasked();
            scale.onTouchEvent(event);
            if(event.getPointerCount()>1||action==MotionEvent.ACTION_POINTER_DOWN){
                multi=true;
                removeCallbacks(hold);
            }
            if(action==MotionEvent.ACTION_DOWN){
                cancelVerseTap();
                stopFling();
                if(velocity!=null)velocity.recycle();
                velocity=VelocityTracker.obtain();
                lastY=startY=event.getRawY();
                lastEvent=event.getEventTime();
                dragging=false;
                multi=false;
                held=false;
                downX=event.getX();
                downY=event.getY();
                postDelayed(hold,ViewConfiguration.getLongPressTimeout());
                getParent().requestDisallowInterceptTouchEvent(true);
            }
            if(velocity!=null)velocity.addMovement(event);
            if(action==MotionEvent.ACTION_MOVE&&Math.hypot(event.getX()-downX,event.getY()-downY)
                >ViewConfiguration.get(getContext()).getScaledTouchSlop())removeCallbacks(hold);
            if(action==MotionEvent.ACTION_MOVE&&!held&&!multi&&!scale.isInProgress()){
                float delta=lastY-event.getRawY();
                if(Math.abs(event.getRawY()-startY)>ViewConfiguration.get(getContext()).getScaledTouchSlop())dragging=true;
                if(dragging)move(delta,Math.abs(delta)*1000f/Math.max(1,event.getEventTime()-lastEvent));
                lastY=event.getRawY();
                lastEvent=event.getEventTime();
            }
            if(action==MotionEvent.ACTION_UP||action==MotionEvent.ACTION_CANCEL){
                removeCallbacks(hold);
                if(action==MotionEvent.ACTION_UP&&!multi&&!held){
                    if(dragging&&velocity!=null){
                        ViewConfiguration config=ViewConfiguration.get(getContext());
                        velocity.computeCurrentVelocity(1000,config.getScaledMaximumFlingVelocity());
                        int speed=-Math.round(velocity.getYVelocity());
                        if(Math.abs(speed)>=config.getScaledMinimumFlingVelocity())fling.start(speed,flingFriction);
                    }else{
                        if(!readerOverlay.clearSelection())scheduleVerseTap(event.getX(),event.getY());
                        performClick();
                    }
                }
                if(velocity!=null){velocity.recycle();velocity=null;}
                dragging=false;
                getParent().requestDisallowInterceptTouchEvent(false);
            }
            return true;
        }

        @Override public boolean performClick(){super.performClick();return true;}
        @Override public boolean onKeyDown(int code,KeyEvent event){
            if(code==KeyEvent.KEYCODE_DPAD_DOWN){move(getHeight()*.6f,0);return true;}
            if(code==KeyEvent.KEYCODE_DPAD_UP){move(-getHeight()*.6f,0);return true;}
            if(code==KeyEvent.KEYCODE_MENU||code==KeyEvent.KEYCODE_ENTER||code==KeyEvent.KEYCODE_DPAD_CENTER){setReadingMenu(true);return true;}
            return super.onKeyDown(code,event);
        }

        private JSONArray visible(){try{return new JSONArray(nativeAccess());}catch(Exception e){return new JSONArray();}}
        private final AccessibilityNodeProvider provider=new AccessibilityNodeProvider(){
            @Override public AccessibilityNodeInfo createAccessibilityNodeInfo(int id){JSONArray a=visible();if(id==View.NO_ID){AccessibilityNodeInfo n=AccessibilityNodeInfo.obtain(ReaderSurface.this);ReaderSurface.this.onInitializeAccessibilityNodeInfo(n);for(int i=0;i<a.length();i++){JSONObject v=a.optJSONObject(i);if(v!=null)n.addChild(ReaderSurface.this,v.optInt("index")+1);}n.addAction(AccessibilityNodeInfo.ACTION_SCROLL_FORWARD);n.addAction(AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD);n.setScrollable(true);n.addAction(new AccessibilityNodeInfo.AccessibilityAction(0x01010002,"Open reading menu"));n.addAction(new AccessibilityNodeInfo.AccessibilityAction(0x01010003,"Open Library"));return n;}
                for(int i=0;i<a.length();i++){JSONObject v=a.optJSONObject(i);if(v==null||v.optInt("index")+1!=id)continue;AccessibilityNodeInfo n=AccessibilityNodeInfo.obtain();n.setSource(ReaderSurface.this,id);n.setParent(ReaderSurface.this);n.setPackageName(getPackageName());n.setClassName("android.view.View");n.setText(v.optString("text"));n.setEnabled(true);n.setFocusable(true);n.setVisibleToUser(isShown());n.setAccessibilityFocused(focused==id);n.addAction(focused==id?AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS:AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS);n.addAction(AccessibilityNodeInfo.ACTION_CLICK);n.addAction(new AccessibilityNodeInfo.AccessibilityAction(0x01010001,"Copy transliteration"));Rect r=new Rect(0,(int)v.optDouble("top"),getWidth(),(int)v.optDouble("bottom"));n.setBoundsInParent(r);int[] xy=new int[2];getLocationOnScreen(xy);r.offset(xy[0],xy[1]);n.setBoundsInScreen(r);return n;}return null;}
            @Override public boolean performAction(int id,int action,Bundle args){finishTypeResize();if(action==0x01010002){setReadingMenu(true);return true;}if(action==0x01010003){showLibrary();return true;}if(action==AccessibilityNodeInfo.ACTION_SCROLL_FORWARD||action==AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD){move(getHeight()*.7f*(action==AccessibilityNodeInfo.ACTION_SCROLL_FORWARD?1:-1),0);return true;}if(id<=0)return false;if(action==AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS||action==AccessibilityNodeInfo.ACTION_CLICK){focused=id;nativeSelect(id-1);AccessibilityEvent e=AccessibilityEvent.obtain(AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUSED);e.setSource(ReaderSurface.this,id);e.setPackageName(getPackageName());e.setClassName("android.view.View");getParent().requestSendAccessibilityEvent(ReaderSurface.this,e);return true;}if(action==AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS){focused=-1;return true;}if(action==0x01010001){copyText(nativeCopyAt(id-1,1),1);return true;}return false;}
        };
        @Override public AccessibilityNodeProvider getAccessibilityNodeProvider(){return provider;}
    }
}
