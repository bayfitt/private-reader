package com.bayfitt.reader.gpu;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.Dialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.animation.ValueAnimator;
import android.graphics.Rect;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.text.InputType;
import android.view.ActionMode;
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
import org.json.*;
import java.io.*;
import java.net.*;
import java.util.*;
import java.util.concurrent.*;

/** Platform bridge only. All source parsing, word pairing, shaping, row geometry,
 * font identity, glyph atlas and reader paint live in the ARM64 Rust library. */
public final class MainActivity extends Activity {
    static { System.loadLibrary("reader_gpu"); }
    private static native String nativeCatalog();
    private static native void nativeBegin(int generation);
    private static native void nativeClose(int generation);
    private static native void nativeResizeType(float size,float focusY);
    private static native void nativeAttach(Surface s,int width,int height,float density,float typePixels);
    private static native void nativeDetach();
    private static native String nativeLoad(byte[] body,String book,int chapter,int verse,int generation,long bodyReadyMs,long requestToBodyMs);
    private static native String nativeLoadLibrary(byte[] packet,int paragraph,int generation,long bodyReadyMs,long requestToBodyMs);
    private static native void nativeViewport(float top,boolean immersive);
    private static native String nativeExtend(byte[] body,String legacy,int section,boolean prepend,int generation);
    private static native void nativeError(int generation,String error);
    private static native void nativeResize(int width,int height);
    private static native void nativeConfigure(int hebrew,int english,int mask,int theme,int face,boolean trope,float size,float anchor);
    private static native void nativeCommentary(int generation,byte[] snapshot);
    private static native void nativeReading(String options);
    static native String nativePalette(String profile);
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
    private final ExecutorService network=Executors.newSingleThreadExecutor();
    private final ExecutorService catalogNetwork=Executors.newSingleThreadExecutor();
    private ReaderConnectionStatus connectionStatus;
    private ConnectionDiagnosticsView startupConnection, advancedConnection;
    private IrohReaderAccess readerAccess;
    private ReaderUpdates updates;
    private Runnable refreshUpdates;
    private LinearLayout networkSettings;
    private ReaderPairing pairing;
    private LinearLayout advancedPanel;
    private final ArrayList<JSONObject> catalog=new ArrayList<>();
    private final RequestScope requests=new RequestScope(),serverVerification=new RequestScope();
    private final ExecutorService serverChecks=Executors.newSingleThreadExecutor();
    private ServerSelection servers;

    private volatile boolean alive=true;
    private Spinner books,style;
    private int theme=0,columnMask=7;
    private LinearLayout root, menuContent;
    private ScrollView readingMenu;
    private LinearLayout menuPane,settingsPanel,commentaryPanel,printPanel;
    private final Switch[] trackSwitches=new Switch[3];
    private TextView serverStatus,detailsText;
    private Runnable finishMenuEdits=()->{};
    private boolean updatingEditions;
    private String displayedEditions="";
    private boolean menuShown,stylePosted;
    private AppPalette palette;
    private AppearanceSettings appearance;
    private AppearanceSettings.Editor appearanceEditor;
    private boolean limitEnglishCompression;
    private boolean englishHyphenation;
    private int maximumEnglishCompression;
    private final Runnable appearanceTick=new Runnable(){
        public void run(){
            if(appearance==null)return;
            refreshAppearance();
            applyStyle();
            ui.postDelayed(this, 60_000L-System.currentTimeMillis()%60_000L);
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
    private JSONObject libraryData,currentMetadata;
    private final RequestScope commentaryRequests=new RequestScope();
    private final ExecutorService commentaryNetwork=Executors.newSingleThreadExecutor();
    private JSONArray commentaryLinks=new JSONArray();
    private Set<String> commentarySelected=new HashSet<>();
    private RequestScope.Ticket baseTicket;
    private String baseReference="",commentaryState="Open a passage to discover its linked commentary.";
    private boolean commentaryPending=false,embeddedNotes=false;

    private int currentSection=0,currentParagraph=1;
    private EditText reference;
    private LinearLayout readerTitle;
    private boolean libraryShown=true,haveReading=false;
    private String catalogOrigin="";
    private EditText chapter,verse;
    private TextView status;
    private ReaderSurface surface;
    private ReaderOverlay readerOverlay;
    private ScrollView footnotePanel;
    private TextView footnoteContent;
    private JSONArray openFootnote;
    private int lineSpacing=1;
    private float lineScale=1.85f,flingFriction=1f;
    private int columnSpacing=ReaderSettings.DEFAULT_COLUMN_GAP;
    private float typeSp=18;
    private String lastStatus="";
    private final Runnable poll=new Runnable(){
        public void run(){
            if(!alive)return;
            updateConnectionDiagnostics();
            try{
                JSONObject info=new JSONObject(nativeStats());
                String state=info.optString("state");
                String label;
                if(state.equals("error")){
                    label="Could not open reader: "+info.optString("error")+". Use Go to retry.";
                    if(!libraryShown&&!menuShown&&!label.equals(lastStatus))setReadingMenu(true);
                }else if(state.equals("ready")||state.equals("partial")){
                    if(commentaryPending&&baseTicket!=null&&info.optInt("generation",-1)==baseTicket.generation){
                        commentaryPending=false;
                        discoverCommentary();
                    }
                    boolean hasNotes=info.optBoolean("embedded_notes");
                    if(embeddedNotes!=hasNotes){embeddedNotes=hasNotes;refreshCommentary();}
                    readerOverlay.update(info);
                    showFootnote(info.optJSONArray("footnote"));
                    if(!readerOverlay.seeking())followScroll(info);
                    label=info.optString("selected")+" · Verified source text";
                } else {
                    label=state.equals("requesting")?"Loading from "+servers.selectedLabel()+"…":"Preparing native GPU reader…";
                }
                if(!label.equals(lastStatus)){
                    status.setText(label);
                    lastStatus=label;
                    surface.sendAccessibilityEvent(AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED);
                }
            }catch(Exception error){status.setText("Native reader status unavailable.");}
            ui.postDelayed(this,libraryShown?300:100);
        }
    };

    private int dp(int n){return Math.round(n*getResources().getDisplayMetrics().density);}
    private float typePixels(){return Math.min(180,typeSp*getResources().getDisplayMetrics().scaledDensity);}
    private LinearLayout row(){LinearLayout r=new LinearLayout(this);r.setOrientation(LinearLayout.HORIZONTAL);r.setGravity(android.view.Gravity.CENTER_VERTICAL);return r;}
    private void toolbar(LinearLayout root,LinearLayout content){HorizontalScrollView scroll=new HorizontalScrollView(this);scroll.setHorizontalScrollBarEnabled(false);scroll.addView(content);root.addView(scroll,new LinearLayout.LayoutParams(-1,-2));}
    private Button button(String label,Runnable action){Button b=new Button(this);b.setText(label);b.setTextSize(13);b.setMinWidth(dp(42));b.setMinimumWidth(dp(42));b.setOnClickListener(v->action.run());return b;}
    private EditText number(String hint,String value){EditText t=new EditText(this);t.setText(value);t.setTextColor(Color.WHITE);t.setTextSize(16);t.setSingleLine(true);t.setSelectAllOnFocus(true);t.setInputType(InputType.TYPE_CLASS_NUMBER);t.setContentDescription(hint);t.setHint(hint);t.setLayoutParams(new LinearLayout.LayoutParams(dp(48),-2));return t;}
    @Override public void onCreate(Bundle saved){super.onCreate(saved);
        readerAccess=IrohReaderAccess.forContext(this);
        updates=ReaderUpdates.get(this);
        connectionStatus=readerAccess.status();
        OwnerFetch.setDefaultAccess(readerAccess);
        root=new LinearLayout(this);root.setOrientation(LinearLayout.VERTICAL);root.setBackgroundColor(Color.rgb(9,12,16));
        root.setOnApplyWindowInsetsListener((v,insets)->{if(android.os.Build.VERSION.SDK_INT>=30){android.graphics.Insets b=insets.getInsets(WindowInsets.Type.systemBars()|WindowInsets.Type.displayCutout());v.setPadding(b.left,b.top,b.right,b.bottom);}else{v.setPadding(insets.getSystemWindowInsetLeft(),insets.getSystemWindowInsetTop(),insets.getSystemWindowInsetRight(),insets.getSystemWindowInsetBottom());}return insets;});
        ArrayList<String> names=new ArrayList<>();try{JSONArray items=new JSONArray(nativeCatalog());for(int i=0;i<items.length();i++){JSONObject item=items.getJSONObject(i);catalog.add(item);String book=item.getString("book");if(!names.contains(book))names.add(book);}}catch(Exception e){throw new IllegalStateException("Compiled chapter catalog invalid",e);}
        android.content.SharedPreferences prefs=getPreferences(MODE_PRIVATE);
        String savedBook=prefs.getString("book","Genesis");int savedChapter=prefs.getInt("chapter",1);int savedVerse=prefs.getInt("verse",3);typeSp=prefs.getFloat("size02",prefs.getInt("size",18));theme=prefs.getInt("theme02",0);lineSpacing=prefs.getInt("lineSpacing04",1);columnSpacing=ReaderSettings.clampColumnGap(prefs.getInt("columnSpacing04",ReaderSettings.DEFAULT_COLUMN_GAP));columnMask=prefs.getInt("columns02",7);
        appearance=AppearanceSettings.load(prefs,theme,readingKelvin(prefs));
        limitEnglishCompression=prefs.getBoolean("limitEnglishCompression",true);
        englishHyphenation=prefs.getBoolean("englishHyphenation",true);
        maximumEnglishCompression=Math.max(0,Math.min(65,prefs.getInt("maxEnglishCompression",35)));
        palette=new AppPalette(appearance.profiles[appearance.active()]);
        theme=palette.light?0:1;
        lineScale=prefs.getFloat("lineScale05",lineSpacing==0?1.45f:lineSpacing==2?2.3f:1.85f);
        flingFriction=prefs.getFloat("friction05",1f);
        textCache=new TextCache(new File(getFilesDir(),"verified-reader-texts"),prefs.getInt("cacheMiB05",TextCache.DEFAULT_MIB));
        tripleTap=new TripleTap(dp(55));
        page=new FrameLayout(this);
        root.addView(page,new LinearLayout.LayoutParams(-1,0,1));
        menuPane=new LinearLayout(this);
        menuPane.setOrientation(LinearLayout.VERTICAL);
        menuPane.setBackgroundColor(palette.background);
        readingMenu=new ScrollView(this);
        readingMenu.setFillViewport(true);
        readingMenu.setVerticalScrollBarEnabled(true);
        readingMenu.setScrollbarFadingEnabled(false);
        readingMenu.setScrollBarStyle(View.SCROLLBARS_INSIDE_INSET);
        readingMenu.setScrollBarSize(dp(5));
        menuPane.addView(readingMenu,new LinearLayout.LayoutParams(-1,0,1));
        readingMenu.setBackgroundColor(palette.background);
        menuContent=new LinearLayout(this);
        menuContent.setOrientation(LinearLayout.VERTICAL);
        readingMenu.addView(menuContent);
        LinearLayout heading=row();
        TextView menuTitle=new TextView(this);menuTitle.setText("Reading menu");menuTitle.setTextSize(24);
        heading.addView(menuTitle,new LinearLayout.LayoutParams(0,-2,1));
        menuContent.addView(heading);
        android.content.SharedPreferences serverPrefs=getSharedPreferences("reader_servers02",MODE_PRIVATE);
        servers=new ServerSelection(new ServerSelection.Store(){public String get(String key,String fallback){return serverPrefs.getString(key,fallback);}public void save(String address,String name,boolean custom){serverPrefs.edit().putString("address",address).putString("name",name).putString("selected",custom?"custom":"default").apply();}});
        readerTitle=bookTitleRow(18);
        menuContent.addView(readerTitle,new LinearLayout.LayoutParams(-1,-2));
        books=choices(names.toArray(new String[0]),Math.max(0,names.indexOf(savedBook)));
        menuContent.addView(books);
        LinearLayout nav=row();
        nav.addView(button("◀",()->step(-1)));
        chapter=number("Chapter",String.valueOf(savedChapter));
        nav.addView(chapter,new LinearLayout.LayoutParams(0,-2,2));
        verse=number("Verse",String.valueOf(savedVerse));
        nav.addView(verse,new LinearLayout.LayoutParams(0,-2,1));
        nav.addView(button("Go",()->load()));
        nav.addView(button("▶",()->step(1)));
        menuContent.addView(nav);
        reference=new EditText(this);reference.setSingleLine(true);reference.setTextSize(14);
        reference.setHint("Reference or daf, e.g. Berakhot 2a");
        reference.setContentDescription("Section reference");
        menuContent.addView(reference);
        menuButtons(button("Library",this::showLibrary),button("Open reference",this::openReference));
        menuButtons(button("Commentary",this::toggleCommentary),button("A−",()->resize(-1)),button("A+",()->resize(1)));
        commentaryPanel=new LinearLayout(this);
        commentaryPanel.setOrientation(LinearLayout.VERTICAL);
        commentaryPanel.setVisibility(View.GONE);
        menuContent.addView(commentaryPanel);
        status=libraryLabel(menuContent,"Open a book in Library",14);
        editionPanel=new LinearLayout(this);
        editionPanel.setOrientation(LinearLayout.VERTICAL);
        editionPanel.setVisibility(View.GONE);
        settingLabel(editionPanel,"Hebrew edition");
        hebrewEditionChoice=choices(new String[]{"Server default"},0);
        editionPanel.addView(hebrewEditionChoice);
        settingLabel(editionPanel,"English edition");
        englishEditionChoice=choices(new String[]{"Server default"},0);
        editionPanel.addView(englishEditionChoice);
        menuContent.addView(editionPanel);
        menuButtons(button("Copy Hebrew",()->copy(0)),button("Copy English",()->copy(2)));
        menuButtons(button("Copy Latin",()->copy(1)),button("Copy plain Latin",()->copy(3)));
        menuButtons(button("Print / Save PDF",this::openPrint));
        printPanel=new LinearLayout(this);
        printPanel.setOrientation(LinearLayout.VERTICAL);
        printPanel.setVisibility(View.GONE);
        menuContent.addView(printPanel);
        settingsPanel=new LinearLayout(this);
        settingsPanel.setOrientation(LinearLayout.VERTICAL);
        menuContent.addView(settingsPanel);
        buildSettings(prefs);
        addAdvancedSettings();
        addUpdateSettings();
        networkSettings=new LinearLayout(this);
        networkSettings.setOrientation(LinearLayout.VERTICAL);
        settingsPanel.addView(networkSettings);
        settingLabel(networkSettings,"Network");
        serverStatus=settingLabel(networkSettings,servers.selectedLabel());
        addServerControls(networkSettings);
        advancedConnection=new ConnectionDiagnosticsView(this,false);
        networkSettings.addView(advancedConnection,new LinearLayout.LayoutParams(-1,-2));
        surface=new ReaderSurface();
        page.addView(surface,new FrameLayout.LayoutParams(-1,-1));
        readerOverlay=new ReaderOverlay();
        page.addView(readerOverlay,new FrameLayout.LayoutParams(-1,-1));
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
            library=new LibraryRepository(textCache);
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
        reference.setOnEditorActionListener((v,action,event)->{openReference();return true;});applyStyle();showLibrary();ui.post(poll);
        if(needsPairing())openPairingSettings();
    }
    private void menuButtons(Button... buttons){
        LinearLayout controls=row();
        for(Button b:buttons)controls.addView(b,new LinearLayout.LayoutParams(0,-2,1));
        menuContent.addView(controls);
    }

    private String readingOptions(AppPalette colors){
        try{
            return new JSONObject().put("spacing",lineSpacing).put("line_scale",lineScale)
                .put("column_gap_dp",columnSpacing).put("palette",colors.nativeColors)
                .put("compression_limit",limitEnglishCompression?maximumEnglishCompression:JSONObject.NULL)
                .put("english_hyphenation",englishHyphenation)
                .toString();
        }catch(JSONException invalid){throw new IllegalStateException(invalid);}
    }

    private void refreshAppearance(){
        AppPalette next=new AppPalette(appearance.profiles[appearance.active()]);
        if(next.background!=palette.background||next.ink!=palette.ink||next.marker!=palette.marker
            ||next.chapterMarker!=palette.chapterMarker){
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
        updates.foreground(true);
        ui.removeCallbacks(appearanceTick);
        ui.post(appearanceTick);
    }

    @Override protected void onStop(){
        ui.removeCallbacks(appearanceTick);
        updates.foreground(false);
        super.onStop();
    }

    private void applyStyle(){
        if(stylePosted||surface==null)return;
        stylePosted=true;
        surface.postOnAnimation(()->{
            stylePosted=false;
            int st=style.getSelectedItemPosition();
            android.content.SharedPreferences p=getPreferences(MODE_PRIVATE);
            int hf=p.getInt("hebrew02",0);
            nativeReading(readingOptions(palette));
            nativeConfigure(hf==0?0:4,p.getInt("english02",0)==0?1:5,columnMask,theme,
                st,p.getBoolean("transliterationCantillation",true),typePixels(),0);
        });
    }

    private void resize(int delta){
        typeSp=Math.max(8,Math.min(64,typeSp+delta));
        getPreferences(MODE_PRIVATE).edit().putFloat("size02",typeSp).apply();
        nativeResizeType(typePixels(),surface.getHeight()/2f);
    }

    private void updateViewport(){nativeViewport(0,true);}

    private void updatePresentation(){
        boolean readerOnly=!libraryShown&&!menuShown;
        menuPane.setVisibility(menuShown?View.VISIBLE:View.GONE);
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
        palette.apply(root);
    }

    private void setReadingMenu(boolean shown){
        if(!shown&&menuShown){
            finishMenuEdits.run();
            ((android.view.inputmethod.InputMethodManager)getSystemService(INPUT_METHOD_SERVICE))
                .hideSoftInputFromWindow(menuPane.getWindowToken(),0);
        }
        if(shown&&!menuShown){
            surface.cancelVerseTap();
            readerOverlay.clearSelection();
            surface.stopFling();
            menuPane.bringToFront();
            updateEditionButtons();
            refreshCommentary();
            serverStatus.setText(servers.selectedLabel());
        }
        menuShown=shown;
        tripleTap.reset();
        tapValid=false;
        updatePresentation();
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
        if(!menuShown&&isTripleTap(event)){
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
        settings.put("compression_limit",limitEnglishCompression?maximumEnglishCompression:JSONObject.NULL)
            .put("english_hyphenation",englishHyphenation);
    }

    void styleDialog(Dialog dialog){palette.dialog(dialog);}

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
        slider.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener(){
            public void onProgressChanged(SeekBar bar,int progress,boolean user){if(user)moved.accept(progress);}
            public void onStartTrackingTouch(SeekBar bar){}
            public void onStopTrackingTouch(SeekBar bar){}
        });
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

    private void readingSettings(){
        setReadingMenu(true);
        readingMenu.post(()->readingMenu.smoothScrollTo(0,settingsPanel.getTop()));
    }

    private ServerOrigin selectedServer() throws IOException {
        ServerOrigin origin=servers.selected();
        return ServerOrigin.DEFAULT.equals(origin)?readerAccess.settings().origin:origin;
    }

    private boolean needsPairing(){
        try{return !servers.isCustom()&&readerAccess.settings().code.isEmpty();}
        catch(IOException error){return false;}
    }

    private void openPairingSettings(){
        readingSettings();
        pairing.setVisibility(View.VISIBLE);
        palette.apply(pairing);
        readingMenu.post(()->readingMenu.smoothScrollTo(0,settingsPanel.getTop()+networkSettings.getTop()+pairing.getTop()));
    }

    private void keepScreenOn(boolean enabled){
        if(enabled)getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        else getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
    }

    private void buildSettings(android.content.SharedPreferences prefs){
        LinearLayout box=settingsPanel;
        box.setPadding(dp(16),dp(4),dp(16),dp(8));
        libraryLabel(box,"Settings",24);
        Switch keepOn=new Switch(this);
        keepOn.setText("Keep screen on");
        keepOn.setChecked(prefs.getBoolean("keepScreenOn",true));
        keepScreenOn(keepOn.isChecked());
        keepOn.setOnCheckedChangeListener((view,enabled)->{
            keepScreenOn(enabled);
            prefs.edit().putBoolean("keepScreenOn",enabled).apply();
        });
        box.addView(keepOn);
        final Runnable[] apply={()->{}};
        appearanceEditor=new AppearanceSettings.Editor(this,appearance,prefs,()->apply[0].run());
        box.addView(appearanceEditor);
        Switch limit=new Switch(this);
        limit.setText("Limit English compression");
        limit.setChecked(limitEnglishCompression);
        box.addView(limit);
        TextView maxLabel=settingLabel(box,"Maximum English compression");
        SeekBar maxCompression=AppPalette.slider(this);
        maxCompression.setMax(65);
        maxCompression.setProgress(maximumEnglishCompression);
        maxCompression.setContentDescription("Maximum English compression");
        box.addView(maxCompression);
        Switch hyphenation=new Switch(this);
        hyphenation.setText("Hyphenate English");
        hyphenation.setChecked(englishHyphenation);
        box.addView(hyphenation);
        SeekBar leading=slider(box,"Line spacing",140,Math.max(0,Math.min(140,Math.round(lineScale*100)-125)));
        SeekBar gap=slider(box,"Column spacing",ReaderSettings.MAX_COLUMN_GAP,columnSpacing);
        String[] families={"Sans","Serif"};
        settingLabel(box,"Hebrew font");
        Spinner hFont=choices(families,Math.min(prefs.getInt("hebrew02",0),1));
        box.addView(hFont);
        settingLabel(box,"English font");
        Spinner eFont=choices(families,prefs.getInt("english02",0));
        box.addView(eFont);
        settingLabel(box,"Transliteration font");
        int savedStyle=prefs.getInt("style",0);
        Spinner latinFont=choices(families,savedStyle==1?1:0);
        style=latinFont;
        box.addView(latinFont);
        Switch cantillation=new Switch(this);
        cantillation.setText("Show cantillation in transliteration");
        cantillation.setChecked(prefs.getBoolean("transliterationCantillation",savedStyle!=2));
        box.addView(cantillation);

        ReadingPreview preview=new ReadingPreview(this);
        menuPane.addView(preview,new LinearLayout.LayoutParams(-1,-2));

        SeekBar friction=slider(box,"Flick friction",150,Math.max(0,Math.min(150,Math.round(flingFriction*100)-50)));
        TextView frictionLabel=settingLabel(box,"");
        Runnable change=()->{
            limitEnglishCompression=limit.isChecked();
            englishHyphenation=hyphenation.isChecked();
            maximumEnglishCompression=maxCompression.getProgress();
            maxCompression.setEnabled(limitEnglishCompression);
            maxLabel.setText("Maximum English compression · "+maximumEnglishCompression+"%");
            lineScale=(125+leading.getProgress())/100f;
            columnSpacing=gap.getProgress();
            flingFriction=frictionAt(friction.getProgress());
            prefs.edit().putInt("hebrew02",hFont.getSelectedItemPosition())
                .putInt("english02",eFont.getSelectedItemPosition())
                .putInt("style",latinFont.getSelectedItemPosition())
                .putBoolean("transliterationCantillation",cantillation.isChecked()).putFloat("lineScale05",lineScale)
                .putInt("columnSpacing04",columnSpacing).putFloat("friction05",flingFriction)
                .putInt("columns02",columnMask).putBoolean("limitEnglishCompression",limitEnglishCompression)
                .putInt("maxEnglishCompression",maximumEnglishCompression)
                .putBoolean("englishHyphenation",englishHyphenation).apply();
            appearance.save(prefs);
            refreshAppearance();
            frictionLabel.setText(String.format(Locale.ROOT,"%.2f× standard friction",flingFriction));
            AppPalette previewColors=new AppPalette(appearance.profiles[appearance.selected]);
            preview.update(readingOptions(previewColors),hFont.getSelectedItemPosition(),
                eFont.getSelectedItemPosition(),latinFont.getSelectedItemPosition(),cantillation.isChecked(),columnMask);
            applyStyle();
        };
        apply[0]=change;
        limit.setOnCheckedChangeListener((view,on)->change.run());
        hyphenation.setOnCheckedChangeListener((view,on)->change.run());
        cantillation.setOnCheckedChangeListener((view,on)->change.run());
        onSlider(maxCompression,value->change.run());
        onSlider(friction,value->change.run());
        settingLabel(box,"Flick to test");
        box.addView(frictionTest(friction),new LinearLayout.LayoutParams(-1,dp(135)));
        for(int i=0;i<3;i++){
            final int bit=1<<i;
            Switch toggle=new Switch(this);
            trackSwitches[i]=toggle;
            toggle.setText(new String[]{"Hebrew","Transliteration","English"}[i]);
            toggle.setChecked((columnMask&bit)!=0);
            toggle.setOnCheckedChangeListener((button,on)->{
                int next=on?columnMask|bit:columnMask&~bit;
                if(next==0){button.setChecked(true);return;}
                columnMask=next;
                change.run();
            });
            box.addView(toggle);
        }
        onSlider(leading,value->change.run());
        onSlider(gap,value->change.run());
        for(Spinner choice:new Spinner[]{hFont,eFont,latinFont})onChoice(choice,change);
        int initialCache=prefs.getInt("cacheMiB05",TextCache.DEFAULT_MIB);
        settingLabel(box,"Downloaded texts · maximum MiB");
        EditText cacheLimit=number("Maximum storage in MiB, 0 disables caching",Integer.toString(initialCache));
        cacheLimit.setLayoutParams(new LinearLayout.LayoutParams(-1,-2));
        box.addView(cacheLimit);
        TextView usage=settingLabel(box,cacheUsage());
        box.addView(button("Clear downloaded text cache",()->{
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
        finishMenuEdits=()->{
            if(cacheLimit.hasFocus())saveCacheLimit.run();
            appearanceEditor.finish.run();
        };
        change.run();
    }

    private String cacheUsage(){
        return String.format(Locale.ROOT,"%.1f MiB of downloaded texts",textCache.size()/1048576.0);
    }

    private void openPrint(){
        if(!haveReading)return;
        if(printPanel.getVisibility()==View.VISIBLE){
            printPanel.setVisibility(View.GONE);
            return;
        }
        printPanel.setVisibility(View.VISIBLE);
        try{
            ServerOrigin origin=selectedServer();
            if(currentMetadata!=null&&!legacyReading){
                ArrayList<JSONObject> sections=new ArrayList<>();
                String title=currentMetadata.getString("title");
                JSONArray entries=currentMetadata.getJSONArray("sections");
                for(int i=0;i<entries.length();i++)sections.add(new JSONObject().put("book",title).put("chapter",i+1));
                PrintController controller=new PrintController(this,sections,library,currentMetadata,hebrewEdition,englishEdition);
                printControllers.add(controller);
                controller.showInline(printPanel,title,""+(currentSection+1),""+currentParagraph,typeSp,columnMask,origin);
            }else{
                if(printController==null){
                    printController=new PrintController(this,catalog,library,null);
                    printControllers.add(printController);
                }
                printController.showInline(printPanel,activeBook,chapter.getText().toString(),verse.getText().toString(),typeSp,columnMask,origin);
            }
        }catch(Exception error){
            dialog().setTitle("Print / Save PDF").setMessage(error.getMessage()).setPositiveButton("Close",null).show();
        }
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
            Toast.makeText(this,error instanceof NumberFormatException?"Enter a chapter and positive verse number":error.getMessage(),Toast.LENGTH_LONG).show();
        }
    }

    private void openQuick(String book,int number,int paragraph){
        withMetadata(book,metadata->{
            int index=LibraryRepository.sectionIndex(metadata,book+" "+number);
            if(index<0)throw new IOException("Choose a chapter in Library");
            openSection(metadata,index,paragraph);
        });
    }

    private interface MetadataAction {void accept(JSONObject meta)throws Exception;}

    private void withMetadata(String title,MetadataAction action){
        try{
            ServerOrigin origin=selectedServer();
            if(!origin.cacheKey().equals(catalogOrigin))throw new IOException("The selected library is still loading.");
            JSONObject work=library.works.get(title);
            if(work==null)throw new IOException("Choose an existing library work");
            RequestScope.Ticket ticket=workRequests.begin(origin);
            network.execute(()->{
                try{
                    JSONObject metadata=library.publicMetadata(ticket.origin,work,ticket);
                    ui.post(()->workRequests.publish(ticket,()->{
                        if(!alive)return;
                        try{if(selectedServer().equals(ticket.origin))action.accept(metadata);}
                        catch(Exception error){Toast.makeText(this,error.getMessage(),Toast.LENGTH_LONG).show();}
                    }));
                }catch(Exception error){
                    ui.post(()->workRequests.publish(ticket,()->{
                        if(alive)Toast.makeText(this,serverError(error),Toast.LENGTH_LONG).show();
                    }));
                }finally{ticket.finished();}
            });
        }catch(Exception error){Toast.makeText(this,error.getMessage(),Toast.LENGTH_LONG).show();}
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

    private LinearLayout libraryBase(String title,String hebrew) {if(libraryPage!=null)page.removeView(libraryPage);libraryPage=new LinearLayout(this);libraryPage.setOrientation(LinearLayout.VERTICAL);libraryPage.setBackgroundColor(Color.rgb(9,12,16));page.addView(libraryPage,new FrameLayout.LayoutParams(-1,-1));
        LinearLayout titles=bookTitleRow(24);
        bindBookTitle(titles,hebrew,title);
        libraryPage.addView(titles,new LinearLayout.LayoutParams(-1,-2));
        return libraryPage;}
    private void showReader(){
        libraryRequests.cancel();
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
        if(libraryPage==null){showLibrary();return;}
        if(libraryPage.getParent()==null)page.addView(libraryPage,new FrameLayout.LayoutParams(-1,-1));
        libraryPage.bringToFront();
        updatePresentation();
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
        libraryRequests.cancel();
        requests.cancel();
        workRequests.cancel();
        libraryData=null;
        catalogOrigin="";
        closeRenderedReader();
        currentMetadata=null;
        activeWork=null;
        activeBook="";
        showLibrary();
    }

    private void showLibrary(){
        setReadingMenu(false);
        closeRenderedReader();
        surface.stopFling();
        libraryShown=true;
        menuShown=false;
        libraryTrail.clear();
        LinearLayout box=libraryBase("Private Reader · Library","ספרייה");
        if(needsPairing()){
            box.addView(button("Pair with a server",this::openPairingSettings));
            updatePresentation();
            return;
        }
        LinearLayout actions=row();
        actions.addView(button("Settings",this::readingSettings));
        if(haveReading)actions.addView(button("Continue reading",this::showReader));
        else {
            android.content.SharedPreferences last=getPreferences(MODE_PRIVATE);
            actions.addView(button("Last reading",()->{
                String recent=last.getString("libraryWork03","");
                if(recent.isEmpty()){load();return;}
                withMetadata(recent,metadata->{
                    int section=LibraryRepository.sectionIndex(metadata,last.getString("libraryRef05",""));
                    openSection(metadata,section>=0?section:last.getInt("librarySection03",0),last.getInt("libraryParagraph03",1));
                });
            }));
        }
        toolbar(box,actions);
        libraryLabel(box,"Triple tap to open the reading menu.",14);
        updatePresentation();
        startupConnection=null;
        try{
            final ServerOrigin origin=selectedServer();
            if(libraryData!=null&&catalogOrigin.equals(origin.cacheKey())){
                library.useCatalog(libraryData);
                libraryContents(libraryData.getJSONArray("toc"),"All books");
                return;
            }
            boolean standard=ServerOrigin.DEFAULT.equals(origin);
            final ConnectionDiagnosticsView console;
            TextView progress=libraryLabel(box,"Loading verified library catalog…",16);
            if(standard){
                console=new ConnectionDiagnosticsView(this,true);
                startupConnection=console;
                box.addView(console,new LinearLayout.LayoutParams(-1,-2));
                progress.setVisibility(View.GONE);
                connectionStatus.update(ReaderConnectionStatus.Step.CATALOG,"Checking saved catalog",ReaderConnectionStatus.WORKING);
                updateConnectionDiagnostics();
            }else console=null;
            RequestScope.Ticket ticket=libraryRequests.begin(origin);
            catalogNetwork.execute(()->loadLibraryCatalog(ticket,box,progress,console));
        }catch(Exception error){libraryLabel(box,error.getMessage(),16);}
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
            if(standard&&!ticket.canceled())connectionStatus.update(ReaderConnectionStatus.Step.CATALOG,
                showedCache?"Offline · saved catalog available":"Could not load catalog",ReaderConnectionStatus.FAILED);
            final boolean hadCache=showedCache;
            ui.post(()->libraryRequests.publish(ticket,()->{
                if(!alive)return;
                if(hadCache&&console!=null){
                    box.removeView(console);
                    if(startupConnection==console)startupConnection=null;
                    progress.setText("Offline · saved catalog available");
                }else if(error instanceof OwnerFetch.ApprovalRequired){
                    progress.setText("Ask the library owner to approve this device.");
                }else progress.setText(serverError(error));
                if(standard&&!hadCache){
                    LinearLayout approval=row();
                    approval.addView(button("Pair with a server",this::openPairingSettings));
                    approval.addView(button("Try again",()->{libraryData=null;showLibrary();}));
                    box.addView(approval);
                }
                progress.setVisibility(View.VISIBLE);
                updateConnectionDiagnostics();
            }));
        }finally{ticket.finished();}
    }

    private void displayLibraryCatalog(RequestScope.Ticket ticket,LinearLayout box,JSONObject data){
        if(!alive)return;
        try{
            library.useCatalog(data);
            libraryData=data;
            catalogOrigin=ticket.origin.cacheKey();
            if(libraryShown&&libraryPage==box)libraryContents(data.getJSONArray("toc"),"All books");
        }catch(JSONException error){libraryLabel(box,error.getMessage(),16);}
    }

    private void libraryContents(JSONArray nodes,String path){
        // All UI mutations are on the Activity thread; response publication
        // keeps the immutable origin ticket until this runnable is enqueued.
        if(Looper.myLooper()!=Looper.getMainLooper()){ui.post(()->libraryContents(nodes,path));return;}
        if(!alive||!libraryShown)return;
        LinearLayout box=libraryPage;libraryLabel(box,path+" · "+library.works.size()+" catalog works",16);
        EditText query=new EditText(this);query.setSingleLine(true);query.setHint("Search English / Hebrew titles");query.setTextColor(Color.WHITE);query.setContentDescription("Search every catalog work by title");box.addView(query);
        ListView list=new ListView(this);box.addView(list,new LinearLayout.LayoutParams(-1,0,1));ArrayList<JSONObject> shown=new ArrayList<>();final int[] limit={200};
        Runnable render=()->{shown.clear();ArrayList<String> labels=new ArrayList<>();String term=query.getText().toString().trim().toLowerCase(Locale.ROOT);
            if(term.isEmpty()){for(int n=0;n<nodes.length();n++){JSONObject item=nodes.optJSONObject(n);if(item==null)continue;shown.add(item);labels.add(item.has("contents")?"▸ "+item.optString("category")+" · "+item.optString("heCategory"):item.optString("title")+"\n"+item.optString("heTitle"));}}
            else{ArrayList<JSONObject> matches=new ArrayList<>();for(JSONObject w:library.works.values())if((w.optString("title")+" "+w.optString("heTitle")+" "+w.optString("aliases")+" "+w.optString("heAliases")).toLowerCase(Locale.ROOT).contains(term))matches.add(w);Collections.sort(matches,(a,b)->a.optString("title").compareToIgnoreCase(b.optString("title")));for(int n=0;n<Math.min(limit[0],matches.size());n++){JSONObject w=matches.get(n);shown.add(w);labels.add(w.optString("title")+"\n"+w.optString("heTitle"));}if(matches.size()>limit[0]){shown.add(null);labels.add("Show more results ("+matches.size()+" matches)");}}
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
            });};
        query.addTextChangedListener(new android.text.TextWatcher(){public void beforeTextChanged(CharSequence s,int start,int count,int after){}public void onTextChanged(CharSequence s,int start,int before,int count){limit[0]=200;render.run();}public void afterTextChanged(android.text.Editable e){}});
        list.setOnItemClickListener((p,v,n,id)->{JSONObject item=shown.get(n);if(item==null){limit[0]+=200;render.run();return;}if(item.has("contents")){libraryTrail.push(libraryPage);libraryBase(item.optString("category"),item.optString("heCategory"));libraryContents(item.optJSONArray("contents"),path+" / "+item.optString("category"));}else showWork(item.optString("title"));});render.run();
    }
    private void showWork(String title){
        withMetadata(title,metadata->showWork(title,metadata));
    }

    private void showWork(String title,JSONObject metadata){
        try{
            if(libraryPage!=null)libraryTrail.push(libraryPage);
            libraryShown=true;
            menuShown=false;
            JSONArray sections=metadata.getJSONArray("sections");
            LinearLayout box=libraryBase(title,hebrewTitle(title));
            updatePresentation();
            if(sections.length()==0){
                libraryLabel(box,"This work has no readable sections in the verified server catalog.",16);
                return;
            }
            box.addView(button("Read from beginning",()->openSection(metadata,0,1)));
            EditText query=new EditText(this);
            query.setHint("Find chapter, section or daf");
            query.setSingleLine(true);
            box.addView(query);
            ListView list=new ListView(this);
            box.addView(list,new LinearLayout.LayoutParams(-1,0,1));
            ArrayList<Integer> entries=new ArrayList<>();
            Runnable render=()->{
                entries.clear();
                ArrayList<String> labels=new ArrayList<>();
                String term=query.getText().toString().trim().toLowerCase(Locale.ROOT);
                for(int i=0;i<sections.length();i++){
                    String reference=sections.optJSONObject(i).optString("ref");
                    if(reference.toLowerCase(Locale.ROOT).contains(term)){entries.add(i);labels.add(reference);}
                }
                list.setAdapter(new ArrayAdapter<String>(this,android.R.layout.simple_list_item_1,labels){
                    @Override public View getView(int position,View recycled,ViewGroup parent){
                        View view=super.getView(position,recycled,parent);
                        palette.apply(view);
                        return view;
                    }
                });
            };
            query.addTextChangedListener(new android.text.TextWatcher(){
                public void beforeTextChanged(CharSequence text,int start,int count,int after){}
                public void onTextChanged(CharSequence text,int start,int before,int count){render.run();}
                public void afterTextChanged(android.text.Editable text){}
            });
            list.setOnItemClickListener((p,v,n,id)->openSection(metadata,entries.get(n),1));
            render.run();
        }catch(Exception error){
            dialog().setTitle("Open library work").setMessage(error.getMessage()).setPositiveButton("Close",null).show();
        }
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
        if(match==null){Toast.makeText(this,"Choose the work and section in Library",Toast.LENGTH_LONG).show();return;}
        final String title=match;
        withMetadata(title,metadata->{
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
        currentSection=index;
        currentParagraph=paragraph;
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
            beginCommentary(ticket,ref);
            showFootnote(null);
            nativeBegin(ticket.generation);
            lastStatus="";
            status.setText("Loading requested section…");
            network.execute(()->{
                try{
                    long started=SystemClock.elapsedRealtime();
                    byte[] body=useLegacy?library.legacy(origin,compiled,ticket):
                        library.fetchEditionPair(origin,metadata,index,he,en,ticket);
                    long ready=SystemClock.elapsedRealtime();
                    requests.publish(ticket,()->{
                        if(!alive)return;
                        if(useLegacy)nativeLoad(body,title,chapterNumber,paragraph,ticket.generation,ready,ready-started);
                        else nativeLoadLibrary(body,paragraph,ticket.generation,ready,ready-started);
                    });
                }catch(Exception error){
                    requests.publish(ticket,()->{if(alive)nativeError(ticket.generation,serverError(error));});
                }finally{ticket.finished();}
            });
        }catch(Exception error){
            dialog().setTitle("Open section").setMessage(error.getMessage()).setPositiveButton("Close",null).show();
        }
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
        fetchAdjacent(base,metadata,activeBook,hebrewEdition,englishEdition,legacyReading,first,previous,count);
    }

    private void fetchAdjacent(RequestScope.Ticket base,JSONObject metadata,String title,
                               String he,String en,boolean legacy,int first,boolean previous,int count){
        fetchingAdjacent=true;
        RequestScope.Ticket ticket=adjacentRequests.begin(base.origin);
        adjacentWorker.execute(()->{
            boolean failed=false;
            try{
                int slots=metadata.getJSONArray("sections").length();
                for(int j=0;j<count;j++){
                    if(!requests.isCurrent(base)||ticket.canceled())break;
                    int n=first+(previous?-j:j);
                    if(n<1||(!legacy&&n>slots))break;
                    JSONObject compiled=legacy?chosen(title,n):null;
                    if(legacy&&compiled==null)break;
                    byte[] body=legacy?library.legacy(ticket.origin,compiled,ticket):
                        library.fetchEditionPair(ticket.origin,metadata,n-1,he,en,ticket);
                    if(!alive||ticket.canceled()||!requests.isCurrent(base))break;
                    String queued=nativeExtend(body,legacy?title:"",n,previous,base.generation);
                    if(!new JSONObject(queued).optBoolean("queued"))break;
                }
            }catch(Exception error){failed=true;}
            finally{
                ticket.finished();
                final boolean networkFailed=failed;
                ui.post(()->{
                    if(adjacentRequests.isCurrent(ticket)){
                        fetchingAdjacent=false;
                        retryAdjacent=SystemClock.elapsedRealtime()+(networkFailed?3500:700);
                    }
                });
            }
        });
    }

    private void closeRenderedReader(){
        if(!haveReading)return;
        haveReading=false;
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
        if(readerOverlay.clearSelection())return;
        if(menuShown){setReadingMenu(false);return;}
        if(openFootnote!=null){nativeDismissFootnote();showFootnote(null);return;}
        if(libraryShown){popLibrary();return;}
        closeRenderedReader();
        openLibraryHistory();
    }

    private void addServerControls(LinearLayout box){
        pairing=new ReaderPairing(this,readerAccess,serverChecks,()->{
            if(!alive)return;
            updates.pairingChanged();
            boolean changed=servers.isCustom();
            servers.chooseDefault();
            try {
                if(changed || !selectedServer().cacheKey().equals(catalogOrigin)) {
                    serverChanged();
                    setReadingMenu(true);
                }
            }catch(IOException error){serverStatus.setText(serverError(error));}
        },view->palette.apply(view));
        box.addView(button("Pair with a server",this::openPairingSettings));
        box.addView(pairing);
        LinearLayout form=new LinearLayout(this);
        form.setOrientation(LinearLayout.VERTICAL);
        form.setVisibility(View.GONE);
        Button defaults=button("Use paired server",()->{
            if(servers.isCustom()){
                try{servers.chooseDefault();serverChanged();setReadingMenu(true);}
                catch(Exception error){serverStatus.setText(serverError(error));}
            }
        });
        box.addView(defaults);
        box.addView(button("Custom server",()->form.setVisibility(form.getVisibility()==View.VISIBLE?View.GONE:View.VISIBLE)));
        box.addView(form);
        EditText name=new EditText(this);name.setSingleLine(true);name.setHint("Optional server name");name.setText(servers.customName());form.addView(name);
        EditText address=new EditText(this);address.setSingleLine(true);address.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_URI|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);address.setHint("https://reader.example:443");address.setText(servers.customAddress());form.addView(address);
        TextView progress=settingLabel(form,"");
        Button verify=button("Verify and use",()->{});
        form.addView(verify);
        verify.setOnClickListener(view->{
            final ServerOrigin candidate;
            try{candidate=ServerOrigin.parse(address.getText().toString());}
            catch(IOException error){address.setError(error.getMessage());return;}
            final String localName=name.getText().toString();
            final RequestScope.Ticket probe=serverVerification.begin(candidate);
            address.setEnabled(false);name.setEnabled(false);verify.setEnabled(false);
            progress.setText("Verifying server…");
            serverChecks.execute(()->{
                try{
                    PublicLibrary.root(probe.origin,probe);
                    ui.post(()->serverVerification.publish(probe,()->{
                        if(!alive)return;
                        servers.acceptVerified(candidate,localName);
                        address.setEnabled(true);name.setEnabled(true);verify.setEnabled(true);
                        progress.setText("Custom server selected.");
                        serverChanged();setReadingMenu(true);
                    }));
                }catch(Exception error){
                    ui.post(()->serverVerification.publish(probe,()->{
                        if(!alive)return;
                        address.setEnabled(true);name.setEnabled(true);verify.setEnabled(true);
                        progress.setText(serverError(error));
                    }));
                }finally{probe.finished();}
            });
        });
    }

    private void beginCommentary(RequestScope.Ticket ticket,String ref){
        commentaryRequests.cancel();
        baseTicket=ticket;
        baseReference=ref;
        commentaryLinks=new JSONArray();
        commentaryPending=currentMetadata==null||!currentMetadata.optBoolean("public")
            ||(ticket.origin.equals(ServerOrigin.DEFAULT)&&library.hasLegacyWork(activeBook));
        commentaryState=commentaryPending?"Discovering existing linked sources after base text loads…":"";
        commentarySelected=new HashSet<>(getPreferences(MODE_PRIVATE).getStringSet(commentaryKey(ticket.origin),Collections.emptySet()));
    }
    private String commentaryKey(ServerOrigin origin){try{byte[] b=java.security.MessageDigest.getInstance("SHA-256").digest(origin.address.getBytes("UTF-8"));StringBuilder h=new StringBuilder();for(byte x:b)h.append(String.format(Locale.ROOT,"%02x",x&255));return "commentary04_"+h;}catch(Exception e){throw new IllegalStateException(e);}}
    private void discoverCommentary(){final RequestScope.Ticket base=baseTicket;if(base==null||!requests.isCurrent(base))return;final String ref=baseReference;final RequestScope.Ticket t=commentaryRequests.begin(base.origin);commentaryNetwork.execute(()->{try{JSONArray links=new CommentaryRepository(library).discover(t.origin,ref,t);ui.post(()->commentaryRequests.publish(t,()->{if(!alive||!requests.isCurrent(base))return;commentaryLinks=links;commentaryState=links.length()==0?"No linked commentary for this passage.":"";refreshCommentary();fetchCommentary();}));}catch(Exception e){ui.post(()->commentaryRequests.publish(t,()->{if(requests.isCurrent(base))commentaryState="Linked sources could not be verified: "+serverError(e);}));}finally{t.finished();}});}
    private void fetchCommentary(){final RequestScope.Ticket base=baseTicket;if(base==null||!requests.isCurrent(base))return;final RequestScope.Ticket ticket=commentaryRequests.begin(base.origin);final JSONArray links=commentaryLinks;final Set<String> selected=new HashSet<>(commentarySelected);nativeCommentary(base.generation,new byte[]{91,93});if(selected.isEmpty())return;commentaryNetwork.execute(()->{try{byte[] snapshot=new CommentaryRepository(library).fetch(ticket.origin,links,selected,ticket);commentaryRequests.publish(ticket,()->{if(alive&&requests.isCurrent(base))nativeCommentary(base.generation,snapshot);});}catch(Exception e){ui.post(()->commentaryRequests.publish(ticket,()->{if(requests.isCurrent(base))commentaryState=serverError(e);}));}finally{ticket.finished();}});}
    private void saveCommentary(){if(baseTicket!=null){getPreferences(MODE_PRIVATE).edit().putStringSet(commentaryKey(baseTicket.origin),new HashSet<>(commentarySelected)).apply();fetchCommentary();}}
    private void toggleCommentary(){
        boolean show=commentaryPanel.getVisibility()!=View.VISIBLE;
        commentaryPanel.setVisibility(show?View.VISIBLE:View.GONE);
        if(show)refreshCommentary();
    }

    private void refreshCommentary(){
        if(commentaryPanel.getVisibility()!=View.VISIBLE)return;
        commentaryPanel.removeAllViews();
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
    private void copyText(String text,int track){if(text==null||text.isEmpty()){Toast.makeText(this,"Nothing to copy in this column",Toast.LENGTH_SHORT).show();return;}((ClipboardManager)getSystemService(CLIPBOARD_SERVICE)).setPrimaryClip(ClipData.newPlainText("Private reader",text));Toast.makeText(this,"Copied "+(track==0?"Hebrew":track==1||track==3?"transliteration":"English"),Toast.LENGTH_SHORT).show();}
    private void addAdvancedSettings(){
        Button advanced=button("Advanced ▸",()->{});
        advanced.setGravity(android.view.Gravity.START|android.view.Gravity.CENTER_VERTICAL);
        settingsPanel.addView(advanced,new LinearLayout.LayoutParams(-1,-2));
        advancedPanel=new LinearLayout(this);
        advancedPanel.setOrientation(LinearLayout.VERTICAL);
        advancedPanel.setVisibility(View.GONE);
        settingsPanel.addView(advancedPanel,new LinearLayout.LayoutParams(-1,-2));
        advancedPanel.addView(button("Rendering details",this::toggleDetails));
        detailsText=settingLabel(advancedPanel,"");
        detailsText.setTextIsSelectable(true);
        detailsText.setVisibility(View.GONE);
        advanced.setContentDescription("Advanced, collapsed");
        advanced.setOnClickListener(view->{
            boolean expanded=advancedPanel.getVisibility()!=View.VISIBLE;
            advancedPanel.setVisibility(expanded?View.VISIBLE:View.GONE);
            advanced.setText(expanded?"Advanced ▾":"Advanced ▸");
            advanced.setContentDescription(expanded?"Advanced, expanded":"Advanced, collapsed");
            if(expanded){
                updateConnectionDiagnostics();
                readingMenu.post(()->readingMenu.smoothScrollTo(0,Math.max(0,advanced.getTop()+settingsPanel.getTop()-dp(8))));
            }
        });
    }

    private void addUpdateSettings(){
        settingLabel(settingsPanel,"App updates");
        TextView updateStatus=settingLabel(settingsPanel,"");
        updateStatus.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        Switch automatic=new Switch(this);
        automatic.setText("Automatic updates");
        automatic.setChecked(updates.automatic());
        automatic.setOnCheckedChangeListener((view,enabled)->updates.automatic(enabled));
        settingsPanel.addView(automatic);
        Button action=button("Download update",()->updates.action(this));
        LinearLayout controls=row();
        controls.addView(button("Check for updates",updates::checkNow));
        controls.addView(action);
        settingsPanel.addView(controls);
        refreshUpdates=()->{
            updateStatus.setText(updates.status());
            action.setVisibility(updates.available()?View.VISIBLE:View.GONE);
            action.setText(updates.ready()?"Install update":"Download update");
        };
        updates.observe(refreshUpdates);
    }

    private void updateConnectionDiagnostics(){
        boolean startupVisible=startupConnection!=null&&startupConnection.isShown();
        boolean advancedVisible=menuShown&&advancedConnection!=null&&advancedConnection.isShown();
        if(!startupVisible&&!advancedVisible)return;
        ReaderConnectionStatus.Snapshot state=connectionStatus.snapshot();
        if(startupVisible)startupConnection.update(state,palette,true);
        if(advancedVisible)advancedConnection.update(state,palette,!servers.isCustom());
    }

    private void toggleDetails(){
        if(detailsText.getVisibility()==View.VISIBLE){detailsText.setVisibility(View.GONE);return;}
        try{
            detailsText.setText(new JSONObject(nativeStats()).toString(2));
            detailsText.setVisibility(View.VISIBLE);
        }catch(Exception e){status.setText("Diagnostics unavailable.");}
    }

    @Override protected void onResume(){
        super.onResume();
        if(readerAccess!=null)readerAccess.networkChanged();
    }

    @Override protected void onActivityResult(int request,int result,Intent data){
        super.onActivityResult(request,result,data);
        if(pairing!=null)pairing.activityResult(request,result,data);
    }

    @Override protected void onDestroy(){alive=false;if(pairing!=null)pairing.close();commentaryRequests.cancel();commentaryNetwork.shutdownNow();adjacentRequests.cancel();adjacentWorker.shutdownNow();surface.stopFling();closeRenderedReader();requests.cancel();libraryRequests.cancel();workRequests.cancel();serverVerification.cancel();ui.removeCallbacks(poll);network.shutdownNow();catalogNetwork.shutdownNow();serverChecks.shutdownNow();for(PrintController controller:printControllers)controller.close();super.onDestroy();}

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
            JSONArray scroll=state.optJSONArray("scroll_progress");
            if(!seeking()){
                progress=scroll==null?0f:(float)scroll.optDouble(0,0);
                visibleFraction=scroll==null?1f:(float)scroll.optDouble(1,1);
            }
            JSONArray current=state.optJSONArray("selection_handles");
            for(int side=0;side<2;side++)handles[side]=current==null?Float.NaN:(float)current.optDouble(side,Double.NaN);
            if(selection!=null)selection.invalidateContentRect();
            invalidate();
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
        private boolean pinchPosted;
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
                        return true;
                    }
                    @Override public boolean onScale(android.view.ScaleGestureDetector detector){
                        pinchSize=Math.max(8f,Math.min(64f,pinchSize*detector.getScaleFactor()));
                        float size=Math.round(pinchSize*2f)/2f;
                        if(size!=typeSp){
                            typeSp=size;
                            pinchFocus=detector.getFocusY();
                            if(!pinchPosted){
                                pinchPosted=true;
                                postOnAnimation(()->{
                                    pinchPosted=false;
                                    if(haveReading)nativeResizeType(typePixels(),pinchFocus);
                                });
                            }
                        }
                        return true;
                    }
                    @Override public void onScaleEnd(android.view.ScaleGestureDetector detector){
                        getPreferences(MODE_PRIVATE).edit().putFloat("size02",typeSp).apply();
                    }
                });
            scale.setQuickScaleEnabled(false);
            getHolder().addCallback(this);
            setFocusable(true);
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_YES);
            setContentDescription("Private Reader. Pinch to resize text within the columns. Flick to scroll. Triple tap to open the reading menu.");
        }

        void stopFling(){fling.stop();readingSpeed=0;}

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
            scrollDirection=delta>0?1:-1;
            readingSpeed=Math.max(0f,speed);
            lastScrollMotion=SystemClock.elapsedRealtime();
            nativeScroll(delta);
            readerOverlay.showBar();
        }

        public void surfaceCreated(SurfaceHolder holder){}
        public void surfaceChanged(SurfaceHolder holder,int format,int width,int height){
            if(attached)nativeResize(width,height);
            else{
                attached=true;
                nativeAttach(holder.getSurface(),width,height,getResources().getDisplayMetrics().density,typePixels());
            }
            updateViewport();
        }
        public void surfaceDestroyed(SurfaceHolder holder){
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
            @Override public boolean performAction(int id,int action,Bundle args){if(action==0x01010002){setReadingMenu(true);return true;}if(action==0x01010003){showLibrary();return true;}if(action==AccessibilityNodeInfo.ACTION_SCROLL_FORWARD||action==AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD){move(getHeight()*.7f*(action==AccessibilityNodeInfo.ACTION_SCROLL_FORWARD?1:-1),0);return true;}if(id<=0)return false;if(action==AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS||action==AccessibilityNodeInfo.ACTION_CLICK){focused=id;nativeSelect(id-1);AccessibilityEvent e=AccessibilityEvent.obtain(AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUSED);e.setSource(ReaderSurface.this,id);e.setPackageName(getPackageName());e.setClassName("android.view.View");getParent().requestSendAccessibilityEvent(ReaderSurface.this,e);return true;}if(action==AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS){focused=-1;return true;}if(action==0x01010001){copyText(nativeCopyAt(id-1,1),1);return true;}return false;}
        };
        @Override public AccessibilityNodeProvider getAccessibilityNodeProvider(){return provider;}
    }
}
