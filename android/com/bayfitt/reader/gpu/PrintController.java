package com.bayfitt.reader.gpu;

import android.app.*;
import android.content.*;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.graphics.*;
import android.graphics.pdf.PdfDocument;
import android.graphics.pdf.PdfRenderer;
import android.os.*;
import android.print.*;
import android.view.*;
import android.widget.*;
import org.json.*;
import java.io.*;
import java.net.HttpURLConnection;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.*;
import java.util.function.BooleanSupplier;
import java.util.function.DoubleConsumer;

/** Native platform print UI. Rust alone plans and shapes all document text.
 * Android PdfRenderer previews the exact PDF; magnification never changes it. */
final class PrintController {
 private final Activity a;
 private final ArrayList<JSONObject> catalog;
 private LibraryRepository library;private JSONObject libraryMetadata;
 private String chosenHebrew="",chosenEnglish="";
 private final ExecutorService worker=Executors.newSingleThreadExecutor();
 private final Handler ui=new Handler(Looper.getMainLooper());
 private final android.content.SharedPreferences prefs;
 private final ArrayList<Session> sessions=new ArrayList<>();
 private volatile boolean closed;
 private LinearLayout menuHost;
 private AlertDialog editorDialog;
 private final PrintPresets presets;
 private static final String[] PAPERS={"Letter","Legal","Tabloid","A3","A4","A5","B5","Executive","Custom"};
 private static final double[][] SIZES={{612,792},{612,1008},{792,1224},{841.89,1190.55},{595.28,841.89},{419.53,595.28},{498.9,708.66},{522,756},{612,792}};
 PrintController(Activity a,ArrayList<JSONObject> catalog){this.a=a;this.catalog=catalog;prefs=a.getSharedPreferences("print02",Context.MODE_PRIVATE);
  presets=new PrintPresets(()->prefs.getString("presets","{}"),value->prefs.edit().putString("presets",value).apply());
 }
 PrintController(Activity a,ArrayList<JSONObject> catalog,LibraryRepository library,JSONObject metadata){this(a,catalog);this.library=library;this.libraryMetadata=metadata;}
 PrintController(Activity a,ArrayList<JSONObject> catalog,LibraryRepository library,JSONObject metadata,String hebrew,String english){
  this(a,catalog,library,metadata);
  chosenHebrew=hebrew;
  chosenEnglish=english;
 }
 private AlertDialog.Builder dialog(){
  return a instanceof MainActivity?((MainActivity)a).dialog():new AlertDialog.Builder(a);
 }
 private void theme(Dialog shown){if(a instanceof MainActivity)((MainActivity)a).styleDialog(shown);}
 private AppPalette currentPalette(){return a instanceof MainActivity?((MainActivity)a).currentPalette():new AppPalette(new AppearanceSettings.Profile());}
 private int dp(int value){return Math.round(value*a.getResources().getDisplayMetrics().density);}
 private String sectionLabel(String ordinal){if(libraryMetadata==null)return ordinal;try{return libraryMetadata.getJSONArray("sections").getJSONObject(Integer.parseInt(ordinal)-1).getString("ref");}catch(Exception e){return libraryMetadata.optJSONArray("sections").optJSONObject(0).optString("ref");}}
 private int sectionNumber(String text)throws Exception{if(libraryMetadata==null)return Integer.parseInt(text);JSONArray sections=libraryMetadata.getJSONArray("sections");int found=-1;for(int n=0;n<sections.length();n++){JSONObject s=sections.getJSONObject(n);if(s.getString("ref").equalsIgnoreCase(text.trim()))return n+1;if(s.getString("address").equalsIgnoreCase(text.trim())){if(found>=0)throw new IOException("Use the full nested section reference to disambiguate this address");found=n;}}if(found>=0)return found+1;throw new IOException("Choose an existing section/daf reference in this work");}
 private void error(Throwable e){
  if(closed)return;
  String message=e.getMessage()==null?"Print preparation failed":e.getMessage();
  TextView details=new TextView(a);details.setText(message);details.setTextIsSelectable(true);details.setPadding(22,14,22,14);
  dialog().setTitle("Print / Save PDF").setView(details)
   .setPositiveButton("Copy error",(d,w)->{
    ClipboardManager clipboard=(ClipboardManager)a.getSystemService(Context.CLIPBOARD_SERVICE);
    if(clipboard!=null)clipboard.setPrimaryClip(ClipData.newPlainText("Print error",message));
    Toast.makeText(a,"Print error copied",Toast.LENGTH_SHORT).show();
   })
   .setNegativeButton("Close",null).show();
 }
 private void layoutNotices(JSONArray notices){StringBuilder text=new StringBuilder();for(int index=0;index<notices.length();index++){if(index>0)text.append("\n\n");text.append(notices.optString(index));}dialog().setTitle("Print source layout").setMessage(text.toString()).setPositiveButton("Close",null).show();}
 private JSONObject parse(String s)throws Exception {JSONObject o=new JSONObject(s);if(o.has("error"))throw new IOException(o.getString("error"));return o;}
 private final class PreparationProgress {
  final ProgressDialog dialog;
  final int sections;
  private final long started=System.nanoTime();
  private int percent;
  private String stage,transferTask,displayed;
  private OwnerFetch.Control transfer;
  private boolean active=true;
  private final Runnable pulse=this::render;

  PreparationProgress(ProgressDialog dialog,int sections){
   this.dialog=dialog;this.sections=sections;
   stage="Preparing sections · 0 / "+sections;
  }
  synchronized void sections(String task,long done,long bytes,long bytesTotal,boolean knownTotal,boolean showBytes){
   stage=task+" · "+done+" / "+sections+" sections";
   if(knownTotal&&bytesTotal>0){
    stage+="\n"+ProgressUnits.transfer(bytes,bytesTotal);
    percent=ProgressUnits.percent(bytes,bytesTotal);
   }else{
    if(showBytes)stage+=" · "+ProgressUnits.bytes(bytes);
    percent=ProgressUnits.percent(done,sections);
   }
  }
  synchronized void step(int done,String detail){
   stage=done+" / 3 steps · "+detail;
   percent=ProgressUnits.percent(done,3);
  }
  synchronized void beginTransfer(OwnerFetch.Control control,String task){
   transfer=control;transferTask=task;
  }
  synchronized void endTransfer(){transfer=null;}
  // This callback only reads counters. It never runs the transport, nor does
  // it queue one UI message per chapter when input is already cached.
  synchronized void render(){
   if(!active||closed||!dialog.isShowing()||a.isFinishing()||a.isDestroyed())return;
   if(dialog.getWindow()!=null&&dialog.getWindow().getDecorView().getWindowVisibility()==View.VISIBLE){
    String message=stage;
    int value=percent;
    if(transfer!=null){
     long packed=WireReaderAccess.forContext(a).printProgress(transfer);
     long length=packed>>>32,got=packed&0xffff_ffffL;
     if(length>0){
      message=transferTask+" · "+ProgressUnits.transfer(got,length);
      value=ProgressUnits.percent(got,length);
     }else{
      message+="\nWaiting for "+transferTask.toLowerCase(Locale.ROOT)+"…";
      if(got>0)message+=" · "+ProgressUnits.bytes(got);
     }
    }
    message+=" · "+value+"%"+ProgressUnits.elapsed(System.nanoTime()-started);
    if(!message.equals(displayed)){
     dialog.setMessage(message);
     dialog.setProgress(value);
     displayed=message;
    }
   }
   ui.postDelayed(pulse,200);
  }
  synchronized void close(){
   active=false;transfer=null;ui.removeCallbacks(pulse);
  }
 }
 private LinearLayout column(){LinearLayout l=new LinearLayout(a);l.setOrientation(LinearLayout.VERTICAL);l.setPadding(18,8,18,8);return l;}
 private TextView label(LinearLayout l,String text){TextView t=new TextView(a);t.setText(text);l.addView(t);return t;}
 private EditText field(LinearLayout l,String title,String value){label(l,title);EditText e=new EditText(a);e.setSingleLine(true);e.setText(value);l.addView(e);return e;}
 private Spinner spinner(LinearLayout l,String title,String[] items,int selected){label(l,title);Spinner s;if(a instanceof MainActivity)s=((MainActivity)a).choices(items,selected);
  else{s=new Spinner(a);s.setAdapter(new ArrayAdapter<String>(a,android.R.layout.simple_spinner_dropdown_item,items));s.setSelection(Math.max(0,selected));}
  l.addView(s);return s;}
 private void watchSpinner(Spinner spinner,Runnable changed){spinner.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener(){public void onItemSelected(AdapterView<?> parent,View view,int position,long id){changed.run();}public void onNothingSelected(AdapterView<?> parent){changed.run();}});}
 private void watchText(EditText input,Runnable changed){input.addTextChangedListener(new android.text.TextWatcher(){public void beforeTextChanged(CharSequence text,int start,int count,int after){}public void onTextChanged(CharSequence text,int start,int before,int count){changed.run();}public void afterTextChanged(android.text.Editable value){}});}
 private Button button(String text,Runnable r){Button b=new Button(a);b.setText(text);b.setOnClickListener(v->r.run());return b;}
 private String points(double value){return Math.abs(value-Math.rint(value))<.01?String.format(Locale.ROOT,"%.0f",value):String.format(Locale.ROOT,"%.1f",value);}
 private SeekBar pointSlider(LinearLayout host,String title,double initial,double minimum,double maximum,double step){
  return pointSlider(host,title,initial,minimum,maximum,step,null);
 }
 private SeekBar pointSlider(LinearLayout host,String title,double initial,double minimum,double maximum,double step,DoubleConsumer changed){
  return slider(host,title,initial,minimum,maximum,step,changed,false);
 }
 private SeekBar slider(LinearLayout host,String title,double initial,double minimum,double maximum,double step,DoubleConsumer changed,boolean physical){
  TextView value=label(host,"");
  int max=Math.max(1,(int)Math.round((maximum-minimum)/step));
  SeekBar slider=new SeekBar(a);slider.setMax(max);
  double safe=Double.isFinite(initial)?initial:minimum;
  int progress=(int)Math.round((Math.max(minimum,Math.min(maximum,safe))-minimum)/step);
  slider.setProgress(Math.max(0,Math.min(max,progress)));
  Runnable update=()->{
   double current=minimum+slider.getProgress()*step;
   value.setText(title+" · "+(physical?PrintSpreadGeometry.measure(current):points(current)));
   if(changed!=null)changed.accept(current);
  };update.run();
  slider.setContentDescription(physical?title+" slider, inches and centimeters":title+" slider");
  slider.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener(){
   public void onProgressChanged(SeekBar view,int position,boolean fromUser){update.run();}
   public void onStartTrackingTouch(SeekBar view){}
   public void onStopTrackingTouch(SeekBar view){}
  });
  host.addView(slider,new LinearLayout.LayoutParams(-1,-2));
  return slider;
 }
 private double sliderPoints(SeekBar slider,double minimum,double step){return minimum+slider.getProgress()*step;}
 private final class NumericSlider {
  final String title,unit;
  final double minimum,maximum,step;
  final boolean physical,integerOnly;
  final BooleanSupplier centimeters;
  final TextView caption,unitView;
  final EditText input;
  final SeekBar slider;
  final DoubleConsumer changed;
  private boolean syncing;
  private double current;

  NumericSlider(LinearLayout host,String title,double initial,double minimum,double maximum,double step,
    String unit,boolean physical,BooleanSupplier centimeters,DoubleConsumer changed){
   this.title=title;this.minimum=minimum;this.maximum=maximum;this.step=step;
   this.unit=unit;this.physical=physical;this.centimeters=centimeters;this.changed=changed;
   this.integerOnly="%".equals(unit);
   caption=label(host,"");
   LinearLayout row=new LinearLayout(a);row.setGravity(Gravity.CENTER_VERTICAL);
   slider=new SeekBar(a);slider.setMax(Math.max(1,(int)Math.round((maximum-minimum)/step)));
   EditText editor=new EditText(a);input=editor;editor.setSingleLine(true);
   editor.setInputType(android.text.InputType.TYPE_CLASS_NUMBER|android.text.InputType.TYPE_NUMBER_FLAG_DECIMAL);
   editor.setSelectAllOnFocus(true);editor.setContentDescription(title+" numeric value");
   LinearLayout.LayoutParams sliderParams=new LinearLayout.LayoutParams(0,-2,1);
   sliderParams.setMarginEnd(dp(8));row.addView(slider,sliderParams);
   row.addView(editor,new LinearLayout.LayoutParams(dp(78),-2));
   TextView units=new TextView(a);unitView=units;units.setText(currentUnit());units.setGravity(Gravity.CENTER_VERTICAL);
   row.addView(units,new LinearLayout.LayoutParams(dp(38),-2));
   host.addView(row,new LinearLayout.LayoutParams(-1,-2));
   double safe=Double.isFinite(initial)?Math.max(minimum,Math.min(maximum,initial)):minimum;
   current=safe;slider.setProgress(progress(safe));editor.setText(formatInput(safe));
   updateCaption(safe);
   slider.setContentDescription(title+" slider");
   slider.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener(){
    public void onProgressChanged(SeekBar view,int position,boolean fromUser){
     if(syncing)return;
     double value=minimum+position*step;
     current=value;syncing=true;input.setError(null);input.setText(formatInput(value));syncing=false;
     updateCaption(value);if(NumericSlider.this.changed!=null)NumericSlider.this.changed.accept(value);
    }
    public void onStartTrackingTouch(SeekBar view){}
    public void onStopTrackingTouch(SeekBar view){}
   });
   editor.addTextChangedListener(new android.text.TextWatcher(){
    public void beforeTextChanged(CharSequence text,int start,int count,int after){}
    public void onTextChanged(CharSequence text,int start,int before,int count){if(!syncing)updateFromInput();}
    public void afterTextChanged(android.text.Editable value){}
   });
   editor.setOnFocusChangeListener((view,hasFocus)->{if(!hasFocus&&!inputValid())setCanonical(current);});
  }

  private int progress(double value){return Math.max(0,Math.min(slider.getMax(),(int)Math.round((value-minimum)/step)));}
  private double perUnit(){return physical?(centimeters!=null&&centimeters.getAsBoolean()?72.0/2.54:72.0):1.0;}
  private String currentUnit(){return physical?(centimeters!=null&&centimeters.getAsBoolean()?"cm":"in"):unit;}
  private String formatInput(double canonical){
   double value=canonical/perUnit();
   if(physical)return String.format(Locale.ROOT,"%.3f",value);
   return Math.abs(value-Math.rint(value))<.005?String.format(Locale.ROOT,"%.0f",value)
    :String.format(Locale.ROOT,"%.2f",value).replaceAll("0+$","").replaceAll("\\.$","");
  }
  private double parseCanonical(String raw)throws Exception{
   double display=Double.parseDouble(raw.trim());double value=display*perUnit();
   if(!Double.isFinite(value)||value<minimum||value>maximum)
    throw new IOException(title+" must be from "+formatInput(minimum)+" to "+formatInput(maximum)+" "+currentUnit());
   if(integerOnly&&Math.abs(value-Math.rint(value))>.0001)throw new IOException(title+" must use a whole percent");
   return value;
  }
  private boolean inputValid(){
   try{double value=parseCanonical(input.getText().toString());input.setError(null);return true;}
   catch(Exception invalid){input.setError(invalid.getMessage()==null?"Enter a valid value":invalid.getMessage());return false;}
  }
  private void updateFromInput(){
   try{
    double value=parseCanonical(input.getText().toString());current=value;input.setError(null);
    syncing=true;slider.setProgress(progress(value));syncing=false;
    updateCaption(value);if(changed!=null)changed.accept(value);
   }catch(Exception invalid){
    syncing=false;input.setError(invalid.getMessage()==null?"Enter a valid value":invalid.getMessage());
   }
  }
  private String captionValue(double value){
   String display=formatInput(value);
   if("%".equals(unit)&&value==0)return display+"% (off)";
   return display+" "+currentUnit();
  }
  private void updateCaption(double value){caption.setText(title+" · "+captionValue(value));}
  void setCanonical(double value){
   if(!Double.isFinite(value))value=minimum;
   current=Math.max(minimum,Math.min(maximum,value));
   syncing=true;slider.setProgress(progress(current));input.setError(null);input.setText(formatInput(current));syncing=false;
   updateCaption(current);if(changed!=null)changed.accept(current);
  }
  void setEnabled(boolean enabled){
   if(!enabled&&!inputValid())setCanonical(current);
   slider.setEnabled(enabled);input.setEnabled(enabled);
   if(!enabled&&"%".equals(unit))caption.setText(title+" · Unlimited");
   else updateCaption(current);
  }
  void refreshUnit(){
   unitView.setText(currentUnit());
   syncing=true;input.setError(null);input.setText(formatInput(current));syncing=false;
   updateCaption(current);
  }
  double value()throws IOException{
   try{return parseCanonical(input.getText().toString());}
   catch(Exception invalid){throw new IOException(invalid.getMessage()==null?title+" is invalid":invalid.getMessage());}
  }
  double lastValue(){return current;}
 }

 private NumericSlider numericSlider(LinearLayout host,String title,double initial,double minimum,double maximum,double step,
   String unit,boolean physical,BooleanSupplier centimeters,DoubleConsumer changed){
  return new NumericSlider(host,title,initial,minimum,maximum,step,unit,physical,centimeters,changed);
 }
 private double physicalPoints(String raw,boolean centimeters)throws IOException{
  try{
   double value=Double.parseDouble(raw.trim());double points=value*(centimeters?72.0/2.54:72.0);
   if(!Double.isFinite(points)||points<144||points>2000)throw new IOException("Paper dimensions must be 2–27.78 in (5.08–70.56 cm)");
   return points;
  }catch(NumberFormatException invalid){throw new IOException("Enter paper dimensions from 2–27.78 in (5.08–70.56 cm)");}
 }
 private String formatPhysical(double points,boolean centimeters){
  return String.format(Locale.ROOT,"%.4f",points/(centimeters?72.0/2.54:72.0));
 }
 private double boundedTrackSize(JSONObject settings,int index,double fallback){
  JSONArray sizes=settings.optJSONArray("track_sizes");
  if(sizes==null||sizes.length()!=3)return fallback;
  Object raw=sizes.opt(index);if(!(raw instanceof Number))return fallback;
  double value=((Number)raw).doubleValue();return Double.isFinite(value)&&value>=8&&value<=48?value:fallback;
 }
 private int savedLimit(JSONObject settings,String key,String retainedKey,int fallback){
  Object retained=settings.opt(retainedKey);
  Object value=retained instanceof Number?retained:settings.opt(key);
  if(value instanceof Number){double number=((Number)value).doubleValue();if(Double.isFinite(number))return (int)Math.max(0,Math.min(65,Math.round(number)));}
  return fallback;
 }
 private boolean savedLimitEnabled(JSONObject settings,String key,boolean missingDefault){
  if(!settings.has(key))return missingDefault;
  Object value=settings.opt(key);return value!=null&&value!=JSONObject.NULL;
 }
 private JSONArray uniformTrackSizes(double size)throws JSONException{return new JSONArray().put(size).put(size).put(size);}
 private void seedFirstRunDefaults(JSONObject settings,double size)throws JSONException{
  if(!settings.has("track_sizes"))settings.put("track_sizes",uniformTrackSizes(size));
  if(!settings.has("compression_limit")){settings.put("compression_limit",35);settings.put("compression_limit_value",35);}
  if(!settings.has("transliteration_compression_limit")){settings.put("transliteration_compression_limit",0);settings.put("transliteration_compression_limit_value",0);}
  if(!settings.has("english_hyphenation"))settings.put("english_hyphenation",true);
 }
 private String[] bookNames(){LinkedHashSet<String> b=new LinkedHashSet<>();for(JSONObject e:catalog)b.add(e.optString("book"));return b.toArray(new String[0]);}
 private int chapterIndex(String book,int ch){for(int i=0;i<catalog.size();i++)if(catalog.get(i).optString("book").equals(book)&&catalog.get(i).optInt("chapter")==ch)return i;return -1;}

 void showInline(LinearLayout host,String currentBook,String ch,String verse,float readingSize,int readingMask,ServerOrigin origin){
  if(closed)return;
  menuHost=host;
  try{JSONObject initial=new JSONObject(prefs.getString("last","{}"));if(!Arrays.asList(bookNames()).contains(initial.optString("startBook",currentBook))||!Arrays.asList(bookNames()).contains(initial.optString("endBook",currentBook))){initial.put("startBook",currentBook);initial.put("endBook",currentBook);initial.put("startCh",Integer.parseInt(ch));initial.put("endCh",Integer.parseInt(ch));initial.put("startV",Integer.parseInt(verse));initial.put("endV",0);}if(!initial.has("size"))initial.put("size",Math.max(8,Math.min(48,readingSize)));if(!prefs.contains("last"))seedFirstRunDefaults(initial,initial.optDouble("size",18));if(!initial.has("columns")){JSONArray cols=new JSONArray();for(int i=0;i<3;i++)cols.put((readingMask&(1<<i))!=0);initial.put("columns",cols);}showEditor(initial,currentBook,ch,verse,origin,false);}catch(Exception e){error(e);}
 }
 void showSampleOnly(ServerOrigin origin){
  if(closed)return;
  menuHost=null;
  try{
   String[] supported=bookNames();
   if(supported.length==0)throw new IOException("No supported source is available for print settings");
   String firstBook=supported[0];
   int firstChapter=1;
   for(JSONObject entry:catalog)if(entry.optString("book").equals(firstBook)){firstChapter=entry.optInt("chapter",1);break;}
   JSONObject initial=new JSONObject(prefs.getString("last","{}"));
   initial.put("startBook",firstBook);initial.put("endBook",firstBook);
   initial.put("startCh",firstChapter);initial.put("endCh",firstChapter);
   initial.put("startV",1);initial.put("endV",0);
   if(!initial.has("size"))initial.put("size",18);
   if(!prefs.contains("last"))seedFirstRunDefaults(initial,initial.optDouble("size",18));
   if(!initial.has("columns"))initial.put("columns",new JSONArray("[true,true,true]"));
   showEditor(initial,firstBook,Integer.toString(firstChapter),"1",origin,true);
  }catch(Exception e){error(e);}
 }
 private void showEditor(JSONObject init,String book,String ch,String verse,ServerOrigin origin)throws Exception{
  showEditor(init,book,ch,verse,origin,false);
 }
 private void showEditor(JSONObject init,String book,String ch,String verse,ServerOrigin origin,boolean sampleOnly)throws Exception{
  AlertDialog previous=editorDialog;editorDialog=null;if(previous!=null&&previous.isShowing())previous.dismiss();
  if(menuHost!=null){menuHost.removeAllViews();label(menuHost,"Print settings are open in the bottom panel.");}
  String[] bookList=bookNames();
  LinearLayout root=column();
  ScrollView settingsScroll=new ScrollView(a);settingsScroll.setFillViewport(false);
  settingsScroll.setLayoutParams(new ViewGroup.LayoutParams(-1,-1));
  settingsScroll.addView(root,new ScrollView.LayoutParams(-1,-2));
  label(root,sampleOnly?"Sample print · generated on this device"
   :"Source: "+(origin.usesPrivateWire()?"Private hub":origin.hostLabel)+". This print job keeps this origin when the reader changes servers.");
  label(root,"Print stays black on white. Binding mirrors inside and outside margins; footers keep Hebrew left and English right.");
  PrintSpreadPreview spreadPreview=new PrintSpreadPreview(a,currentPalette());
  root.addView(spreadPreview,new LinearLayout.LayoutParams(-1,dp(218)));
  CheckBox sampleText=new CheckBox(a);sampleText.setText("Show sample text");sampleText.setChecked(true);
  root.addView(sampleText,new LinearLayout.LayoutParams(-1,-2));
  final boolean[] centimeters={"cm".equalsIgnoreCase(init.optString("units","in"))};
  Spinner units=spinner(root,"Physical measurement units",new String[]{"Inches (in)","Centimeters (cm)"},centimeters[0]?1:0);
  final Runnable[] refreshSpread={()->{}};
  LinearLayout tabRow=new LinearLayout(a);root.addView(tabRow,new LinearLayout.LayoutParams(-1,-2));
  LinearLayout textPage=column(),marginPage=column(),layoutPage=column();
  LinearLayout[] pages={textPage,marginPage,layoutPage};
  for(LinearLayout page:pages)root.addView(page,new LinearLayout.LayoutParams(-1,-2));
  Runnable[] selectPage=new Runnable[3];
  String[] tabs={"Text","Margins","Layout"};
  for(int i=0;i<3;i++){
   final int selected=i;
   Button tab=button(tabs[i],()->{for(int n=0;n<pages.length;n++)pages[n].setVisibility(n==selected?View.VISIBLE:View.GONE);settingsScroll.scrollTo(0,0);});
   tabRow.addView(tab,new LinearLayout.LayoutParams(0,-2,1));
   selectPage[i]=()->{for(int n=0;n<pages.length;n++)pages[n].setVisibility(n==selected?View.VISIBLE:View.GONE);settingsScroll.scrollTo(0,0);};
  }
  Button resetButton=button("Reset defaults",()->{});root.addView(resetButton);
  final double[] legacyBase={Math.max(8,Math.min(48,init.optDouble("size",18)))};
  NumericSlider hebrewSize=numericSlider(textPage,"Hebrew text size",boundedTrackSize(init,0,legacyBase[0]),8,48,.1,"pt",false,null,value->refreshSpread[0].run());
  NumericSlider transliterationSize=numericSlider(textPage,"Transliteration text size",boundedTrackSize(init,1,legacyBase[0]),8,48,.1,"pt",false,null,value->refreshSpread[0].run());
  NumericSlider englishSize=numericSlider(textPage,"English text size",boundedTrackSize(init,2,legacyBase[0]),8,48,.1,"pt",false,null,value->refreshSpread[0].run());
  EditText overrides=field(textPage,"Per-page text size overrides, e.g. page 2:22 (repaginates)",init.optString("overrideText",""));
  final JSONObject[] facingSizes={new JSONObject()};
  String[] marginNames={"top","bottom","inside","outside","gutter"};
  String[] marginLabels={"Top margin","Bottom margin","Inside margin","Outside margin","Extra spine gutter"};
  double[] defaults={36,36,24,24,0};NumericSlider[] margins=new NumericSlider[5];
  for(int i=0;i<margins.length;i++)margins[i]=numericSlider(marginPage,marginLabels[i],init.optDouble(marginNames[i],defaults[i]),0,720,1,"",true,()->centimeters[0],value->refreshSpread[0].run());
  boolean englishLimited=savedLimitEnabled(init,"compression_limit",true);
  boolean transliterationLimited=savedLimitEnabled(init,"transliteration_compression_limit",false);
  SettingsCheckRow englishLimitToggle=new SettingsCheckRow(a,"Limit English compression",englishLimited,null);
  textPage.addView(englishLimitToggle,new LinearLayout.LayoutParams(-1,-2));
  NumericSlider englishLimit=numericSlider(textPage,"Maximum English compression",savedLimit(init,"compression_limit","compression_limit_value",35),0,65,1,"%",false,null,value->refreshSpread[0].run());
  SettingsCheckRow transliterationLimitToggle=new SettingsCheckRow(a,"Limit transliteration compression",transliterationLimited,null);
  textPage.addView(transliterationLimitToggle,new LinearLayout.LayoutParams(-1,-2));
  NumericSlider transliterationLimit=numericSlider(textPage,"Maximum transliteration compression",savedLimit(init,"transliteration_compression_limit","transliteration_compression_limit_value",0),0,65,1,"%",false,null,value->refreshSpread[0].run());
  SettingsCheckRow hyphenation=new SettingsCheckRow(a,"Hyphenate English",init.optBoolean("english_hyphenation",true),null);
  textPage.addView(hyphenation,new LinearLayout.LayoutParams(-1,-2));
  englishLimit.setEnabled(englishLimitToggle.isChecked());
  transliterationLimit.setEnabled(transliterationLimitToggle.isChecked());
  englishLimitToggle.setOnCheckedChangeListener((view,on)->{englishLimit.setEnabled(on);refreshSpread[0].run();});
  transliterationLimitToggle.setOnCheckedChangeListener((view,on)->{transliterationLimit.setEnabled(on);refreshSpread[0].run();});
  hyphenation.setOnCheckedChangeListener((view,on)->refreshSpread[0].run());
  String[] names=bookList;
  LinearLayout range=sampleOnly?column():layoutPage;
  Spinner startBook=spinner(range,"From book",names,Arrays.asList(names).indexOf(init.optString("startBook",book)));
  EditText startCh=field(range,libraryMetadata==null?"From chapter":"From section / daf (full reference or unique address)",sectionLabel(init.optString("startCh",ch)));
  EditText startV=field(range,libraryMetadata==null?"From verse":"From paragraph in section",init.optString("startV",verse));
  Spinner endBook=spinner(range,"Through book",names,Arrays.asList(names).indexOf(init.optString("endBook",book)));
  EditText endCh=field(range,libraryMetadata==null?"Through chapter":"Through section / daf",sectionLabel(init.optString("endCh",ch)));
  EditText endV=field(range,libraryMetadata==null?"Through verse (0 = last verse of chapter)":"Through paragraph (0 = last in section)",init.optString("endV","0"));
  if(!sampleOnly)range.addView(button("Whole supported book (selected From book)",()->{String b=startBook.getSelectedItem().toString();int last=1;for(JSONObject e:catalog)if(e.optString("book").equals(b))last=Math.max(last,e.optInt("chapter"));endBook.setSelection(startBook.getSelectedItemPosition());startCh.setText(sectionLabel("1"));startV.setText("1");endCh.setText(sectionLabel(""+last));endV.setText("0");}));
  Spinner family=spinner(layoutPage,"Document font families (including footer)",new String[]{"Sans","Serif"},init.optBoolean("serif",false)?1:0);
  Spinner binding=spinner(layoutPage,"Binding",new String[]{"Left-bound","Right-bound"},init.optBoolean("right_bound",false)?1:0);
  Spinner paper=spinner(layoutPage,"Paper preset",PAPERS,init.optInt("paper",0));
  double shortSide=Math.min(init.optDouble("width",612),init.optDouble("height",792));
  double longSide=Math.max(init.optDouble("width",612),init.optDouble("height",792));
  final double[] dimensions={shortSide,longSide};
  int matchingPaper=SIZES.length-1;
  for(int n=0;n<SIZES.length-1;n++)if(Math.abs(shortSide-SIZES[n][0])<.5&&Math.abs(longSide-SIZES[n][1])<.5){matchingPaper=n;break;}
  paper.setSelection(matchingPaper);
  EditText width=field(layoutPage,"Paper short side (in / cm)",formatPhysical(shortSide,centimeters[0]));
  EditText height=field(layoutPage,"Paper long side (in / cm)",formatPhysical(longSide,centimeters[0]));
  width.setInputType(android.text.InputType.TYPE_CLASS_NUMBER|android.text.InputType.TYPE_NUMBER_FLAG_DECIMAL);
  height.setInputType(android.text.InputType.TYPE_CLASS_NUMBER|android.text.InputType.TYPE_NUMBER_FLAG_DECIMAL);
  width.setContentDescription("Paper short side in the selected physical unit");
  height.setContentDescription("Paper long side in the selected physical unit");
  final boolean[] firstPaper={true},updatingPaper={false};
  paper.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener(){
   public void onItemSelected(AdapterView<?> p,View v,int n,long id){
    if(firstPaper[0]){firstPaper[0]=false;return;}
    if(updatingPaper[0])return;
    if(n<SIZES.length-1){
     dimensions[0]=SIZES[n][0];dimensions[1]=SIZES[n][1];
     width.setError(null);height.setError(null);
     width.setText(formatPhysical(dimensions[0],centimeters[0]));height.setText(formatPhysical(dimensions[1],centimeters[0]));
    }
    refreshSpread[0].run();
   }
   public void onNothingSelected(AdapterView<?> p){}
  });
  Spinner orientation=spinner(layoutPage,"Orientation",new String[]{"Portrait","Landscape"},init.optBoolean("landscape",false)?1:0);
  watchSpinner(family,()->refreshSpread[0].run());
  watchSpinner(binding,()->refreshSpread[0].run());
  watchSpinner(orientation,()->refreshSpread[0].run());
  final boolean[] cols={true,true,true};JSONArray colInit=init.optJSONArray("columns");for(int i=0;i<3;i++)if(colInit!=null)cols[i]=colInit.optBoolean(i,true);
  if(!cols[0]&&!cols[1]&&!cols[2])cols[0]=true;
  SettingsCheckRow[] columnRows=new SettingsCheckRow[3];
  for(int i=0;i<3;i++){
   final int n=i;
   SettingsCheckRow row=new SettingsCheckRow(a,new String[]{"Hebrew","Transliteration","English"}[i],cols[i],(control,on)->{
    cols[n]=on;
    if(!cols[0]&&!cols[1]&&!cols[2]){cols[n]=true;control.setChecked(true);Toast.makeText(a,"Keep at least one print column visible",Toast.LENGTH_SHORT).show();}
    refreshSpread[0].run();
   });
   columnRows[i]=row;
   layoutPage.addView(row,new LinearLayout.LayoutParams(-1,-2));
  }
  refreshSpread[0]=()->{
   if(!spreadPreview.isShown())return;
   double w=dimensions[0],h=dimensions[1];
   double top=margins[0].lastValue(),bottom=margins[1].lastValue();
   double inside=margins[2].lastValue(),outside=margins[3].lastValue();
   double gutter=margins[4].lastValue();
   spreadPreview.setSettings(new PrintSpreadGeometry.Settings(w,h,orientation.getSelectedItemPosition()==1,
     top,bottom,inside,outside,gutter,facingSizes[0].optDouble("2",legacyBase[0]),facingSizes[0].optDouble("3",legacyBase[0]),binding.getSelectedItemPosition()==1,
     family.getSelectedItemPosition()==1,sampleText.isChecked(),cols));
   spreadPreview.setTrackSizes(hebrewSize.lastValue(),transliterationSize.lastValue(),englishSize.lastValue(),legacyBase[0]);
   Integer englishCap=englishLimitToggle.isChecked()?(int)Math.round(englishLimit.lastValue()):null;
   Integer transliterationCap=transliterationLimitToggle.isChecked()?(int)Math.round(transliterationLimit.lastValue()):null;
   spreadPreview.setTextOptions(englishCap,transliterationCap,hyphenation.isChecked());
  };
  Runnable updateDimensions=()->{
   try{
    dimensions[0]=physicalPoints(width.getText().toString(),centimeters[0]);width.setError(null);
   }catch(IOException invalid){width.setError(invalid.getMessage());return;}
   try{
    dimensions[1]=physicalPoints(height.getText().toString(),centimeters[0]);height.setError(null);
   }catch(IOException invalid){height.setError(invalid.getMessage());return;}
   int matched=-1;
   for(int n=0;n<SIZES.length-1;n++)if(Math.abs(dimensions[0]-SIZES[n][0])<.5&&Math.abs(dimensions[1]-SIZES[n][1])<.5){matched=n;break;}
   int selected=matched<0?SIZES.length-1:matched;
   if(paper.getSelectedItemPosition()!=selected){updatingPaper[0]=true;paper.setSelection(selected);updatingPaper[0]=false;}
   refreshSpread[0].run();
  };
  watchText(width,updateDimensions);watchText(height,updateDimensions);
  sampleText.setOnCheckedChangeListener((button,checked)->refreshSpread[0].run());
  Runnable previewTextSizes=()->{
   try{facingSizes[0]=parseTextOverrides(overrides.getText().toString());overrides.setError(null);}catch(Exception incomplete){overrides.setError(incomplete.getMessage());return;}
   refreshSpread[0].run();
  };
  watchText(overrides,previewTextSizes);
  previewTextSizes.run();
  watchSpinner(units,()->{
   boolean next=units.getSelectedItemPosition()==1;
   if(next==centimeters[0])return;
   double widthPoints,heightPoints;
   try{widthPoints=physicalPoints(width.getText().toString(),centimeters[0]);width.setError(null);}
   catch(IOException invalid){units.setSelection(centimeters[0]?1:0);width.setError("Correct paper dimensions before changing units");return;}
   try{heightPoints=physicalPoints(height.getText().toString(),centimeters[0]);height.setError(null);}
   catch(IOException invalid){units.setSelection(centimeters[0]?1:0);height.setError("Correct paper dimensions before changing units");return;}
   centimeters[0]=next;
   dimensions[0]=widthPoints;dimensions[1]=heightPoints;
   width.setText(formatPhysical(widthPoints,next));height.setText(formatPhysical(heightPoints,next));
   for(NumericSlider margin:margins)margin.refreshUnit();
   refreshSpread[0].run();
  });
  final Runnable[] resetDefaults={()->{}};
  resetButton.setOnClickListener(v->resetDefaults[0].run());
  EditText presetName=field(layoutPage,"Preset name","");
  final java.util.concurrent.Callable<JSONObject> settings=()->{
   JSONObject s=new JSONObject(init.toString());
   s.put("startBook",startBook.getSelectedItem());s.put("startCh",sectionNumber(startCh.getText().toString()));s.put("startV",Integer.parseInt(startV.getText().toString()));
   s.put("endBook",endBook.getSelectedItem());s.put("endCh",sectionNumber(endCh.getText().toString()));s.put("endV",Integer.parseInt(endV.getText().toString()));
   s.put("serif",family.getSelectedItemPosition()==1);s.put("right_bound",binding.getSelectedItemPosition()==1);s.put("paper",paper.getSelectedItemPosition());
   double widthPoints=physicalPoints(width.getText().toString(),centimeters[0]);
   double heightPoints=physicalPoints(height.getText().toString(),centimeters[0]);
   s.put("width",widthPoints);s.put("height",heightPoints);s.put("landscape",orientation.getSelectedItemPosition()==1);
   s.put("units",centimeters[0]?"cm":"in");s.put("size",legacyBase[0]);
   JSONArray trackSizes=new JSONArray().put(hebrewSize.value()).put(transliterationSize.value()).put(englishSize.value());s.put("track_sizes",trackSizes);
   for(int i=0;i<5;i++)s.put(marginNames[i],margins[i].value());
   JSONArray cc=new JSONArray();for(boolean c:cols)cc.put(c);s.put("columns",cc);
   double englishPercent=englishLimitToggle.isChecked()?englishLimit.value():englishLimit.lastValue();
   double transliterationPercent=transliterationLimitToggle.isChecked()?transliterationLimit.value():transliterationLimit.lastValue();
   s.put("compression_limit",englishLimitToggle.isChecked()?Math.round(englishPercent):JSONObject.NULL);
   s.put("compression_limit_value",Math.round(englishPercent));
   s.put("transliteration_compression_limit",transliterationLimitToggle.isChecked()?Math.round(transliterationPercent):JSONObject.NULL);
   s.put("transliteration_compression_limit_value",Math.round(transliterationPercent));
   s.put("english_hyphenation",hyphenation.isChecked());
   String ot=overrides.getText().toString().trim();s.put("overrideText",ot);
   s.put("overrides",parseTextOverrides(ot));
   validatePrintSettings(s);return s;
  };
  Spinner preset=spinner(layoutPage,"Saved presets",new String[]{"Choose a print preset"},0);
  Runnable resetPresets=()->{
   try{
    ArrayList<String> namesList=new ArrayList<>();
    namesList.add("Choose a print preset");
    namesList.addAll(presets.names());
    ArrayAdapter<String> adapter=new ArrayAdapter<>(a,android.R.layout.simple_spinner_item,namesList);
    adapter.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);
    preset.setOnItemSelectedListener(null);
    preset.setAdapter(adapter);
    preset.setEnabled(namesList.size()>1);
    preset.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener(){
     public void onItemSelected(AdapterView<?> parent,View view,int index,long id){
      if(index==0)return;
      try{showEditor(presets.load(namesList.get(index)),book,ch,verse,origin,sampleOnly);}catch(Exception e){error(e);}
     }
     public void onNothingSelected(AdapterView<?> parent){}
    });
   }catch(Exception e){error(e);}
  };
  resetPresets.run();
  resetDefaults[0]=()->{
   if(centimeters[0])units.setSelection(0);
   centimeters[0]=false;for(NumericSlider margin:margins)margin.refreshUnit();
   legacyBase[0]=18;
   hebrewSize.setCanonical(18);transliterationSize.setCanonical(18);englishSize.setCanonical(18);
   width.setError(null);height.setError(null);dimensions[0]=612;dimensions[1]=792;
   width.setText(formatPhysical(612,false));height.setText(formatPhysical(792,false));
   updatingPaper[0]=true;paper.setSelection(0);updatingPaper[0]=false;
   orientation.setSelection(0);family.setSelection(0);binding.setSelection(0);
   for(int i=0;i<margins.length;i++)margins[i].setCanonical(defaults[i]);
   englishLimit.setCanonical(35);transliterationLimit.setCanonical(0);
   englishLimitToggle.setChecked(true);transliterationLimitToggle.setChecked(true);
   englishLimit.setEnabled(true);transliterationLimit.setEnabled(true);hyphenation.setChecked(true);
   overrides.setText("");facingSizes[0]=new JSONObject();sampleText.setChecked(true);
   for(int i=0;i<cols.length;i++)columnRows[i].setChecked(true);
   for(int i=0;i<pages.length;i++)pages[i].setVisibility(i==0?View.VISIBLE:View.GONE);
   settingsScroll.scrollTo(0,0);refreshSpread[0].run();
  };
  selectPage[0].run();
  AlertDialog sheet=dialog().setTitle("Print settings")
   .setView(settingsScroll)
   .setNegativeButton("Close",null)
   .setNeutralButton("Save preset",null)
   .setPositiveButton(sampleOnly?"Print sample":"Build PDF preview",null)
   .create();
  editorDialog=sheet;
  sheet.setOnDismissListener(d->{if(editorDialog==sheet)editorDialog=null;});
  sheet.show();theme(sheet);
  refreshSpread[0].run();
  Window window=sheet.getWindow();if(window!=null){window.setGravity(Gravity.BOTTOM);window.setLayout(-1,WindowManager.LayoutParams.MATCH_PARENT);window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);}
  sheet.getButton(DialogInterface.BUTTON_NEUTRAL).setOnClickListener(v->{
   try{JSONObject ready=settings.call();if(!sampleOnly)validateRange(ready);presets.save(presetName.getText().toString(),ready);resetPresets.run();Toast.makeText(a,"Preset saved",Toast.LENGTH_SHORT).show();}
   catch(Exception e){error(e);}
  });
  sheet.getButton(DialogInterface.BUTTON_POSITIVE).setOnClickListener(v->{
   try{JSONObject ready=settings.call();if(sampleOnly){validatePrintSettings(ready);sheet.dismiss();printSyntheticSample(ready);}else{validateRange(ready);prefs.edit().putString("last",ready.toString()).apply();sheet.dismiss();prepare(ready,origin);}}
   catch(Exception e){error(e);}
  });
  try{JSONObject restored=settings.call();if(!sampleOnly)validateRange(restored);}catch(Exception invalid){sheet.dismiss();throw invalid;}
 }
 private JSONObject parseTextOverrides(String input)throws IOException,JSONException{
  JSONObject sizes=new JSONObject();
  String trimmed=input.trim();
  if(trimmed.isEmpty())return sizes;
  for(String pair:trimmed.split(",",-1)){
   String[] parts=pair.trim().split(":",-1);
   if(parts.length!=2)throw new IOException("Use page number and text size for overrides, for example 2:22");
   int page=Integer.parseInt(parts[0].trim());
   double size=Double.parseDouble(parts[1].trim());
   if(page<1||size<8||size>48||!Double.isFinite(size))
    throw new IOException("Use a positive page number and text size from 8 to 48");
   String key=Integer.toString(page);
   if(sizes.has(key))throw new IOException("Use each page number only once in text overrides");
   sizes.put(key,size);
  }
  return sizes;
 }
 private void validatePrintSettings(JSONObject s)throws Exception{
  PrintSettingsValidation.validate(s);
 }
 private void printSyntheticSample(JSONObject settings){
  try{
   double width=settings.getDouble("width"),height=settings.getDouble("height");
   if(settings.optBoolean("landscape",false)){double side=Math.max(width,height);height=Math.min(width,height);width=side;}
   else{double side=Math.min(width,height);height=Math.max(width,height);width=side;}
   PrintAttributes.MediaSize media=new PrintAttributes.MediaSize("READER_SAMPLE","Reader sample paper",
    (int)Math.round(width/72*1000),(int)Math.round(height/72*1000));
   PrintAttributes attributes=new PrintAttributes.Builder().setMediaSize(media)
    .setResolution(new PrintAttributes.Resolution("reader-sample","Reader sample",300,300))
    .setMinMargins(PrintAttributes.Margins.NO_MARGINS).setColorMode(PrintAttributes.COLOR_MODE_MONOCHROME).build();
   ((PrintManager)a.getSystemService(Context.PRINT_SERVICE)).print("Reader synthetic sample",new SampleAdapter(settings),attributes);
  }catch(Exception e){error(e);}
 }
 private final class SampleAdapter extends PrintDocumentAdapter{
  private volatile JSONObject settings;
  SampleAdapter(JSONObject settings)throws JSONException{this.settings=new JSONObject(settings.toString());}
  @Override public void onLayout(PrintAttributes old,PrintAttributes attrs,CancellationSignal cancel,LayoutResultCallback cb,Bundle extras){
   try{
    if(cancel.isCanceled()){cb.onLayoutCancelled();return;}
    JSONObject selected=new JSONObject(settings.toString());
    PrintAttributes.MediaSize media=attrs.getMediaSize();
    if(media!=null){selected.put("width",media.getWidthMils()*72./1000);selected.put("height",media.getHeightMils()*72./1000);selected.put("landscape",media.getWidthMils()>media.getHeightMils());}
    PrintAttributes.Margins minimum=attrs.getMinMargins();
    if(minimum!=null){double minSide=Math.min(selected.optDouble("outside",24),selected.optDouble("inside",24)+selected.optDouble("gutter",0));if(minimum.getLeftMils()*72./1000>minSide+.1||minimum.getRightMils()*72./1000>minSide+.1||minimum.getTopMils()*72./1000>selected.optDouble("top",36)+.1||minimum.getBottomMils()*72./1000>selected.optDouble("bottom",36)+.1)throw new IOException("The selected printer needs larger margins; adjust them in inches or centimeters.");}
    validatePrintSettings(selected);settings=selected;
    cb.onLayoutFinished(new PrintDocumentInfo.Builder("Reader-synthetic-sample.pdf")
     .setContentType(PrintDocumentInfo.CONTENT_TYPE_DOCUMENT).setPageCount(2).build(),old==null||!attrs.equals(old));
   }catch(Exception e){if(cancel.isCanceled())cb.onLayoutCancelled();else cb.onLayoutFailed(e.getMessage());}
  }
  @Override public void onWrite(PageRange[] ranges,ParcelFileDescriptor destination,CancellationSignal cancel,WriteResultCallback cb){
   JSONObject selected;
   try{selected=new JSONObject(settings.toString());}catch(Exception invalid){try{destination.close();}catch(IOException ignored){}cb.onWriteFailed("Invalid sample settings");return;}
   worker.execute(()->{
    PdfDocument document=null;
    try{
     if(cancel.isCanceled()){cb.onWriteCancelled();return;}
     PrintSpreadGeometry.Settings geometrySettings=sampleGeometry(selected,true);
     PrintSpreadGeometry.Spread spread=PrintSpreadGeometry.create(geometrySettings);
     PrintSpreadGeometry.Page[] pages={spread.left,spread.right};
     ArrayList<PageRange> written=new ArrayList<>();
     document=new PdfDocument();
     for(int index=0;index<pages.length;index++){
      if(!requested(ranges,index))continue;
      if(cancel.isCanceled()){cb.onWriteCancelled();return;}
      PrintSpreadGeometry.Page page=pages[index];
      PdfDocument.Page out=document.startPage(new PdfDocument.PageInfo.Builder(
       (int)Math.round(page.width),(int)Math.round(page.height),index+1).create());
      drawSamplePage(out.getCanvas(),page,geometrySettings,selected);
      document.finishPage(out);
      written.add(new PageRange(index,index));
     }
     if(written.isEmpty())throw new IOException("No requested sample pages");
     if(cancel.isCanceled()){cb.onWriteCancelled();return;}
     document.writeTo(new FileOutputStream(destination.getFileDescriptor()));
     if(cancel.isCanceled())cb.onWriteCancelled();else cb.onWriteFinished(written.toArray(new PageRange[0]));
    }catch(Exception e){if(cancel.isCanceled())cb.onWriteCancelled();else cb.onWriteFailed(e.getMessage()==null?"Synthetic sample write failed":e.getMessage());}
    finally{if(document!=null)document.close();try{destination.close();}catch(IOException ignored){}}
   });
  }
 }
 private boolean requested(PageRange[] ranges,int page){for(PageRange range:ranges)if(page>=range.getStart()&&page<=range.getEnd())return true;return false;}
 private PrintSpreadGeometry.Settings sampleGeometry(JSONObject settings,boolean showSample)throws JSONException{
  JSONArray columns=settings.optJSONArray("columns");boolean[] visible=new boolean[3];for(int i=0;i<3;i++)visible[i]=columns==null||columns.optBoolean(i,true);
  JSONObject overrides=settings.optJSONObject("overrides");
  double size=settings.optDouble("size",18);
  return new PrintSpreadGeometry.Settings(settings.optDouble("width",612),settings.optDouble("height",792),
   settings.optBoolean("landscape",false),settings.optDouble("top",36),settings.optDouble("bottom",36),
   settings.optDouble("inside",24),settings.optDouble("outside",24),settings.optDouble("gutter",0),
   overrides==null?size:overrides.optDouble("2",size),overrides==null?size:overrides.optDouble("3",size),
   settings.optBoolean("right_bound",false),settings.optBoolean("serif",false),showSample,visible);
 }
 private void drawSamplePage(Canvas canvas,PrintSpreadGeometry.Page page,PrintSpreadGeometry.Settings settings,JSONObject selected){
  Paint paint=new Paint(Paint.ANTI_ALIAS_FLAG);paint.setColor(Color.BLACK);paint.setStyle(Paint.Style.FILL);
  canvas.drawColor(Color.WHITE);
  float width=(float)page.width,height=(float)page.height;
  float top=(float)settings.top,bottom=(float)settings.bottom;
  float left=(float)page.leftMargin,right=(float)page.rightMargin;
  Paint rule=new Paint(Paint.ANTI_ALIAS_FLAG);rule.setColor(Color.LTGRAY);rule.setStyle(Paint.Style.STROKE);rule.setStrokeWidth(0.75f);
  canvas.drawRect(left,top,width-right,height-bottom,rule);
  paint.setTypeface(Typeface.create(settings.serif?"serif":"sans-serif",Typeface.BOLD));
  canvas.save();
  canvas.clipRect(left,top,width-right,height-bottom);
  paint.setTextSize((float)page.fontSize);
  drawFittedText(canvas,"SYNTHETIC PRINT SAMPLE · PAGE "+page.number,left,top+paint.getTextSize(),width-left-right,paint);
  paint.setTypeface(Typeface.create(settings.serif?"serif":"sans-serif",Typeface.NORMAL));
  float contentWidth=Math.max(1,width-left-right);int count=0;for(boolean on:settings.columns)if(on)count++;
  if(count==0){canvas.restore();return;}
  float columnWidth=contentWidth/count;int visible=0;
  String[] headers={"HEBREW","TRANSLITERATION","ENGLISH"};
  JSONArray trackSizes=selected.optJSONArray("track_sizes");
  double legacyBase=Math.max(8,Math.min(48,selected.optDouble("size",18)));
  for(int column=0;column<3;column++){
   if(!settings.columns[column])continue;
   Object rawSize=trackSizes!=null&&trackSizes.length()==3?trackSizes.opt(column):null;
   double trackSize=rawSize instanceof Number?((Number)rawSize).doubleValue():legacyBase;
   if(!Double.isFinite(trackSize)||trackSize<8||trackSize>48)trackSize=legacyBase;
   paint.setTextSize((float)Math.max(8,Math.min(48,trackSize*page.fontSize/legacyBase)));
   float x=left+visible*columnWidth+columnWidth*.04f;
   paint.setTypeface(Typeface.create(settings.serif?"serif":"sans-serif",Typeface.BOLD));
   drawFittedText(canvas,headers[column],x,top+paint.getTextSize()*3,columnWidth*.9f,paint);
   paint.setTypeface(Typeface.create(settings.serif?"serif":"sans-serif",Typeface.NORMAL));
   float baseline=top+paint.getTextSize()*4.5f;
   for(int row=0;row<30&&baseline<height-bottom;row++,baseline+=paint.getTextSize()*1.65f){
    drawFittedText(canvas,"Synthetic sample text "+(row+1),x,baseline,columnWidth*.9f,paint);
   }
   visible++;
  }
  canvas.restore();
 }
 private static void drawFittedText(Canvas canvas,String text,float x,float baseline,float width,Paint paint){
  float measured=paint.measureText(text);
  if(measured<=width||measured<=0){canvas.drawText(text,x,baseline,paint);return;}
  canvas.save();canvas.translate(x,baseline);canvas.scale(width/measured,1);canvas.drawText(text,0,0,paint);canvas.restore();
 }
 private int[] validateRange(JSONObject s)throws Exception{validatePrintSettings(s);int first=chapterIndex(s.getString("startBook"),s.getInt("startCh")),last=chapterIndex(s.getString("endBook"),s.getInt("endCh"));if(first<0||last<first||s.getInt("startV")<1||s.getInt("endV")<0||(first==last&&s.getInt("endV")!=0&&s.getInt("endV")<s.getInt("startV")))throw new IOException("Choose an ordered range of existing sections in this work");if(last-first+1>4096)throw new IOException("This job exceeds 4096 sections. Choose a smaller range.");return new int[]{first,last};}
 private boolean needsLocalTrackSizes(JSONObject settings){
  JSONArray sizes=settings.optJSONArray("track_sizes");if(sizes==null)return false;
  double legacy=settings.optDouble("size",18);
  for(int i=0;i<3;i++){
   Object raw=sizes.length()==3?sizes.opt(i):null;
   if(!(raw instanceof Number))return true;
   double value=((Number)raw).doubleValue();
   if(!Double.isFinite(value)||Math.abs(value-legacy)>.001)return true;
  }
  return false;
 }
 private final class Session {
  final File root;final long job;final JSONObject settings;final ServerOrigin origin;final int[] range;final PreparationProgress progress;volatile boolean canceled;boolean released;volatile HttpURLConnection active;JSONObject snapshot;boolean remote,localSourcesReady;String backendNotice="";
  Session(JSONObject settings,ServerOrigin origin,int[] range,PreparationProgress progress)throws Exception{this.settings=new JSONObject(settings.toString());this.origin=origin;this.range=range.clone();this.progress=progress;root=new File(a.getCacheDir(),"reader-print-"+UUID.randomUUID());job=PrintBridge.create(root.getAbsolutePath());if(job==0)throw new IOException("Could not create private print workspace");sessions.add(this);}
  void cancel(){canceled=true;progress.close();PrintBridge.cancel(job);HttpURLConnection c=active;if(c!=null)c.disconnect();}
  void release(){if(released)return;released=true;cancel();worker.execute(()->PrintBridge.release(job));sessions.remove(this);}
  boolean stopped(){return canceled||closed;}
  OwnerFetch.Control control(){return new OwnerFetch.Control(){public boolean canceled(){return stopped();}public void opened(HttpURLConnection c){active=c;if(stopped())c.disconnect();}};}
  void prepareRemote(JSONObject s)throws Exception{
   if(needsLocalTrackSizes(s)){
    backendNotice="The server does not support independent print text sizes yet; this PDF is rendering on this device.";
    return;
   }
   if(libraryMetadata==null||!libraryMetadata.optBoolean("public")||range[0]<0||range[1]>=catalog.size())throw new IOException("Remote rendering is unavailable for this source");
   String book=catalog.get(range[0]).optString("book");
   if(!book.equals(catalog.get(range[1]).optString("book")))throw new IOException("Remote print supports one work per request");
   int completed=0;
   for(int i=range[0];i<=range[1];i++){
    if(stopped())throw new IOException("Canceled");
    int from=i==range[0]?s.getInt("startV"):1,through=i==range[1]?s.getInt("endV"):0;
    parse(PrintBridge.addRemoteSection(job,libraryMetadata.toString(),i,from,through,chosenHebrew,chosenEnglish));
    progress.sections("Preparing server request",++completed,0,0,false,false);
   }
   remote=true;progress.step(1,"sections ready");
  }
  JSONObject remoteMetadata(JSONObject s)throws Exception{
   if(stopped())throw new IOException("Canceled");
   useSettings(s);
   JSONObject request=parse(PrintBridge.remoteRequest(job,s.toString(),"metadata","null"));
   OwnerFetch.Control requestControl=control();progress.beginTransfer(requestControl,"Server layout response");byte[] response;
   try{response=OwnerFetch.postPrint(origin,request.toString().getBytes(StandardCharsets.UTF_8),requestControl);}finally{progress.endTransfer();}
   if(stopped())throw new IOException("Canceled");
   JSONObject result=parse(PrintBridge.remoteResponse(job,response,"metadata",""));
   result.put("remote",true);
   return result;
  }
  File remotePdf(JSONObject s,int[] pages,String name)throws Exception{
   if(stopped())throw new IOException("Canceled");
   useSettings(s);
   JSONArray selected=null;if(pages!=null){selected=new JSONArray();for(int n:pages)selected.put(n);}
   JSONObject request=parse(PrintBridge.remoteRequest(job,s.toString(),"pdf",selected==null?"null":selected.toString()));
   OwnerFetch.Control requestControl=control();progress.beginTransfer(requestControl,"Server PDF response");byte[] response;
   try{response=OwnerFetch.postPrint(origin,request.toString().getBytes(StandardCharsets.UTF_8),requestControl);}finally{progress.endTransfer();}
   if(stopped())throw new IOException("Canceled");
   JSONObject info=parse(PrintBridge.remoteResponse(job,response,"pdf",name));
   if(!"pdf".equals(info.optString("kind"))||info.optLong("bytes")<1)throw new IOException("Remote print returned no PDF");
   File file=new File(root,name);if(!file.isFile()||file.length()!=info.getLong("bytes"))throw new IOException("Remote PDF was not saved completely");
   return file;
  }
  void useSettings(JSONObject current)throws JSONException{
   if(current==settings)return;
   ArrayList<String> old=new ArrayList<>();Iterator<String> keys=settings.keys();while(keys.hasNext())old.add(keys.next());for(String key:old)settings.remove(key);
   keys=current.keys();while(keys.hasNext()){String key=keys.next();settings.put(key,current.get(key));}
  }
  void fetchLocal()throws Exception{
   if(localSourcesReady)return;
   OwnerFetch.Control control=control();
   int totalSections=range[1]-range[0]+1,completed=0;long receivedBytes=0,sourceBytesTotal=0;
   long[] sourceSectionBytes=new long[totalSections];Arrays.fill(sourceSectionBytes,-1);
   boolean sourceBytesKnown=libraryMetadata!=null;
   if(sourceBytesKnown){for(int n=0;n<totalSections;n++){sourceSectionBytes[n]=library.sectionBytes(libraryMetadata,range[0]+n);if(sourceSectionBytes[n]<0)sourceBytesKnown=false;else sourceBytesTotal+=sourceSectionBytes[n];}}
   progress.sections("Fetching local source data",0,0,sourceBytesTotal,sourceBytesKnown,libraryMetadata==null);
   for(int i=range[0];i<=range[1];i++){
    if(stopped())throw new IOException("Canceled");
    JSONObject e=catalog.get(i);int from=i==range[0]?settings.getInt("startV"):1,through=i==range[1]?settings.getInt("endV"):0;
    if(libraryMetadata==null){byte[] body=library==null?OwnerFetch.get(origin,e.getString("file"),control):library.legacy(origin,e,control);receivedBytes+=body.length;parse(PrintBridge.add(job,body,e.getString("book"),e.getInt("chapter"),from,through));}
    else{byte[] packet=library.fetchEditionPair(origin,libraryMetadata,i,chosenHebrew,chosenEnglish,control);if(sourceBytesKnown)receivedBytes+=sourceSectionBytes[i-range[0]];parse(PrintBridge.addLibrary(job,packet,from,through));}
    progress.sections("Fetching local source data",++completed,receivedBytes,sourceBytesTotal,sourceBytesKnown,libraryMetadata==null);
   }
   localSourcesReady=true;progress.step(1,"sections ready");
  }
  JSONObject localBuild(JSONObject s)throws Exception{fetchLocal();JSONObject result=parse(PrintBridge.build(job,s.toString()));progress.step(2,"layout complete · "+result.getInt("pages")+" pages");return result;}
  JSONObject build(JSONObject s)throws Exception{
   if(stopped())throw new IOException("Canceled");
   validatePrintSettings(s);
   useSettings(s);
   if(remote){try{JSONObject result=remoteMetadata(s);progress.step(2,"layout complete · "+result.getInt("pages")+" pages");return result;}catch(Exception failure){if(stopped())throw failure;remote=false;backendNotice="Server rendering failed; this PDF is being rendered on this device.";}}
   return localBuild(s);
  }
  File pdf(JSONObject sourceSnapshot,int[] pages,String name)throws Exception{
   if(stopped())throw new IOException("Canceled");
   validatePrintSettings(settings);
   if(remote){try{return remotePdf(settings,pages,name);}catch(Exception failure){if(stopped())throw failure;remote=false;backendNotice="Server rendering failed; this PDF is being rendered on this device.";JSONObject local=localBuild(settings);if(local.getInt("pages")!=sourceSnapshot.getInt("pages"))throw new IOException("Server and local page layouts differ; choose a smaller page range or retry when the server is available.");snapshot=local;sourceSnapshot=local;}}
   JSONArray ns=new JSONArray();for(int n:pages)ns.put(n);File f=new File(root,name);parse(PrintBridge.pdf(job,sourceSnapshot.getLong("snapshot"),ns.toString(),f.getAbsolutePath()));return f;
  }
 }
 private void prepare(JSONObject settings,ServerOrigin origin)throws Exception{
  int[] range=validateRange(settings);ProgressDialog progress=new ProgressDialog(a);progress.setTitle("Preparing private PDF");progress.setProgressStyle(ProgressDialog.STYLE_HORIZONTAL);progress.setMax(100);progress.setProgressNumberFormat(null);progress.setProgressPercentFormat(null);progress.setProgress(0);progress.setIndeterminate(false);progress.setMessage("Preparing sections · 0 / "+(range[1]-range[0]+1)+" · 0%");Session session=new Session(settings,origin,range,new PreparationProgress(progress,range[1]-range[0]+1));progress.setCancelable(true);progress.setButton(DialogInterface.BUTTON_NEGATIVE,"Cancel",(d,w)->session.cancel());progress.setOnCancelListener(d->session.cancel());progress.setOnDismissListener(d->session.progress.close());progress.show();theme(progress);session.progress.render();
  worker.execute(()->{try{
   String title=(libraryMetadata==null?settings.getString("startBook")+" "+settings.getInt("startCh"):sectionLabel(""+settings.getInt("startCh")))+":"+settings.getInt("startV")+" – "+(libraryMetadata==null?settings.getString("endBook")+" "+settings.getInt("endCh"):sectionLabel(""+settings.getInt("endCh")))+":"+(settings.getInt("endV")==0?"end":settings.getInt("endV"));settings.put("title",title);session.settings.put("title",title);
   try{session.prepareRemote(settings);}catch(Exception unsupported){if(session.stopped())throw unsupported;session.remote=false;session.backendNotice="Server rendering is unavailable; this PDF is being rendered on this device.";}
   session.snapshot=session.build(settings);int count=session.snapshot.getInt("pages");int[] pages=new int[count];for(int n=0;n<count;n++)pages[n]=n+1;
   File pdf=session.pdf(session.snapshot,pages,"preview-"+UUID.randomUUID()+".pdf");session.progress.step(3,"ready · "+ProgressUnits.bytes(pdf.length()));
   ui.post(()->{progress.dismiss();if(!closed&&!session.canceled)preview(session,pdf);else session.release();});
  }catch(Exception e){ui.post(()->{progress.dismiss();if(!session.canceled&&!closed)error(e);session.release();});}});
 }
 private void preview(Session session,File pdf){
  try{
   PdfRenderer renderer=new PdfRenderer(ParcelFileDescriptor.open(pdf,ParcelFileDescriptor.MODE_READ_ONLY));
   if(session.remote&&renderer.getPageCount()!=session.snapshot.getInt("pages"))
    throw new IOException("Server PDF page count differs from its layout metadata");
   LinearLayout box=column();
   if(!session.backendNotice.isEmpty())label(box,session.backendNotice);
   JSONArray notices=session.snapshot.optJSONArray("notices");
   if(notices!=null&&notices.length()>0){
    label(box,"Some verses use independent source columns at this paper width and text size. Reduce print size or widen paper to restore paired rows.");
    box.addView(button("Which verses?",()->layoutNotices(notices)));
   }
   AppPalette palette=currentPalette();
   TextView info=label(box,"Exact PDF preview · pinch to magnify, drag to pan.");
   ZoomPage image=new ZoomPage(a,palette);
   box.addView(image,new LinearLayout.LayoutParams(-1,0,1));
   final int[] page={0};
   final boolean[] printing={false};
   Runnable render=()->{
    int n=page[0];
    info.setText("PDF page "+(n+1)+" of "+renderer.getPageCount()+" · "+ProgressUnits.bytes(pdf.length())+" · pinch magnifies only");
    worker.execute(()->{
     try{
      Bitmap bitmap;
      synchronized(renderer){
       PdfRenderer.Page p=renderer.openPage(n);
       float scale=Math.min(2f,1400f/p.getWidth());
       bitmap=Bitmap.createBitmap(Math.round(p.getWidth()*scale),Math.round(p.getHeight()*scale),Bitmap.Config.ARGB_8888);
       bitmap.eraseColor(Color.WHITE);
       p.render(bitmap,null,null,PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY);
       p.close();
      }
      ui.post(()->image.setPage(bitmap));
     }catch(Exception e){ui.post(()->error(e));}
    });
   };
   LinearLayout nav=new LinearLayout(a);
   nav.addView(button("Previous",()->{if(page[0]>0){page[0]--;render.run();}}));
   nav.addView(button("Next",()->{if(page[0]+1<renderer.getPageCount()){page[0]++;render.run();}}));
   nav.addView(button("Fit page",()->{image.zoom=1;image.dx=image.dy=0;image.invalidate();}));
   box.addView(nav);

   SizeSample sample=new SizeSample(a,palette);
   label(box,"Type sample · scales immediately; Apply scales all text tracks and rebuilds the exact PDF.");
   box.addView(sample,new LinearLayout.LayoutParams(-1,dp(112)));
   SeekBar previewSize=pointSlider(box,"Overall print text size",session.settings.optDouble("size",18),8,48,.5,sample::setPoints);
   Button applySize=button("Scale all tracks and rebuild preview",()->{});
   box.addView(applySize);

   AlertDialog dialog=dialog().setTitle("Native PDF preview").setView(box)
    .setNegativeButton("Close",null)
    .setNeutralButton("Change settings",(d,w)->{
     try{showEditor(session.settings,session.settings.optString("startBook"),session.settings.optString("startCh"),session.settings.optString("startV"),session.origin);}
     catch(Exception e){error(e);}
    })
    .setPositiveButton("Print / Save PDF",(d,w)->{printing[0]=true;launchPrint(session);})
    .create();
   applySize.setOnClickListener(v->{
    try{
     JSONObject adjusted=new JSONObject(session.settings.toString());
     double chosenSize=sliderPoints(previewSize,8,.5);
     if(Math.abs(chosenSize-session.settings.optDouble("size",18))<.001){
      Toast.makeText(a,"The PDF already uses this text size",Toast.LENGTH_SHORT).show();
      return;
     }
     double oldBase=Math.max(8,Math.min(48,session.settings.optDouble("size",18)));
     JSONArray oldTracks=session.settings.optJSONArray("track_sizes"),scaledTracks=new JSONArray();
     for(int i=0;i<3;i++){
      Object raw=oldTracks!=null&&oldTracks.length()==3?oldTracks.opt(i):null;
      double previous=raw instanceof Number?((Number)raw).doubleValue():oldBase;
      if(!Double.isFinite(previous)||previous<8||previous>48)previous=oldBase;
      scaledTracks.put(Math.max(8,Math.min(48,previous*chosenSize/oldBase)));
     }
     adjusted.put("track_sizes",scaledTracks);
     adjusted.put("size",chosenSize);
     validateRange(adjusted);
     prefs.edit().putString("last",adjusted.toString()).apply();
     dialog.dismiss();
     prepare(adjusted,session.origin);
    }catch(Exception e){error(e);}
   });
   dialog.setOnDismissListener(d->{
    Runnable cleanup=()->{synchronized(renderer){renderer.close();}};
    if(worker.isShutdown())cleanup.run();else worker.execute(cleanup);
    image.dispose();
    if(!printing[0])session.release();
   });
   dialog.show();
   theme(dialog);
   dialog.getWindow().setLayout(-1,(int)(a.getResources().getDisplayMetrics().heightPixels*.9));
   render.run();
  }catch(Exception e){error(e);session.release();}
 }
 private void launchPrint(Session session){
  try{double width=session.snapshot.getDouble("width"),height=session.snapshot.getDouble("height");PrintAttributes.MediaSize media=new PrintAttributes.MediaSize("READER_CUSTOM","Reader paper",(int)Math.round(width/72*1000),(int)Math.round(height/72*1000));PrintAttributes attrs=new PrintAttributes.Builder().setMediaSize(media).setResolution(new PrintAttributes.Resolution("reader","Reader",300,300)).setMinMargins(PrintAttributes.Margins.NO_MARGINS).setColorMode(PrintAttributes.COLOR_MODE_MONOCHROME).build();((PrintManager)a.getSystemService(Context.PRINT_SERVICE)).print("Private Reader PDF",new Adapter(session),attrs);}catch(Exception e){error(e);session.release();}
 }
 private final class Adapter extends PrintDocumentAdapter{
  final Session session;volatile JSONObject snapshot;
  Adapter(Session session){this.session=session;snapshot=session.snapshot;}
  @Override public void onLayout(PrintAttributes old,PrintAttributes attrs,CancellationSignal cancel,LayoutResultCallback cb,Bundle extras){cancel.setOnCancelListener(()->PrintBridge.cancel(session.job));worker.execute(()->{try{if(cancel.isCanceled()||session.canceled){cb.onLayoutCancelled();return;}PrintBridge.reset(session.job);if(cancel.isCanceled()){PrintBridge.cancel(session.job);cb.onLayoutCancelled();return;}JSONObject s=new JSONObject(session.settings.toString());PrintAttributes.MediaSize m=attrs.getMediaSize();if(m!=null){s.put("width",m.getWidthMils()*72./1000);s.put("height",m.getHeightMils()*72./1000);s.put("landscape",m.getWidthMils()>m.getHeightMils());}
    PrintAttributes.Margins mm=attrs.getMinMargins();if(mm!=null){double minSide=Math.min(s.getDouble("outside"),s.getDouble("inside")+s.getDouble("gutter"));if(mm.getLeftMils()*72./1000>minSide+.1||mm.getRightMils()*72./1000>minSide+.1||mm.getTopMils()*72./1000>s.getDouble("top")+.1||mm.getBottomMils()*72./1000>s.getDouble("bottom")+.1)throw new IOException("Printer minimum margins exceed this preset. Increase margins in Reader settings.");}
    validatePrintSettings(s);
    if(Math.abs(s.getDouble("width")-snapshot.getDouble("width"))>.1||Math.abs(s.getDouble("height")-snapshot.getDouble("height"))>.1){JSONObject previous=snapshot;snapshot=session.build(s);if(previous.has("snapshot"))PrintBridge.dropSnapshot(session.job,previous.getLong("snapshot"));session.snapshot=snapshot;}
    if(cancel.isCanceled()){cb.onLayoutCancelled();return;}int preset=8;double shortSide=Math.min(s.getDouble("width"),s.getDouble("height")),longSide=Math.max(s.getDouble("width"),s.getDouble("height"));for(int i=0;i<SIZES.length-1;i++)if(Math.abs(shortSide-SIZES[i][0])<.2&&Math.abs(longSide-SIZES[i][1])<.2)preset=i;s.put("paper",preset);prefs.edit().putString("last",s.toString()).apply();cb.onLayoutFinished(new PrintDocumentInfo.Builder("Private-Reader.pdf").setContentType(PrintDocumentInfo.CONTENT_TYPE_DOCUMENT).setPageCount(snapshot.getInt("pages")).build(),old==null||!attrs.equals(old));
   }catch(Exception e){if(cancel.isCanceled())cb.onLayoutCancelled();else{cb.onLayoutFailed(e.getMessage());ui.post(()->error(new IOException("Print layout failed: "+(e.getMessage()==null?"Unknown printer error":e.getMessage()),e)));}}});}
  @Override public void onWrite(PageRange[] ranges,ParcelFileDescriptor destination,CancellationSignal cancel,WriteResultCallback cb){final JSONObject selectedSnapshot=snapshot;cancel.setOnCancelListener(()->PrintBridge.cancel(session.job));worker.execute(()->{File f=null;try{if(cancel.isCanceled()||session.canceled){cb.onWriteCancelled();return;}PrintBridge.reset(session.job);if(cancel.isCanceled()){PrintBridge.cancel(session.job);cb.onWriteCancelled();return;}int count=selectedSnapshot.getInt("pages");ArrayList<Integer> selected=new ArrayList<>();ArrayList<PageRange> actual=new ArrayList<>();for(int n=0;n<count;n++)for(PageRange r:ranges)if(n>=r.getStart()&&n<=r.getEnd()){selected.add(n+1);actual.add(new PageRange(n,n));break;}if(selected.isEmpty())throw new IOException("No requested pages");int[] ns=new int[selected.size()];for(int i=0;i<ns.length;i++)ns[i]=selected.get(i);f=session.pdf(selectedSnapshot,ns,"selected-"+UUID.randomUUID()+".pdf");if(session.snapshot!=null&&session.snapshot.has("snapshot"))snapshot=session.snapshot;try(InputStream in=new FileInputStream(f);OutputStream out=new FileOutputStream(destination.getFileDescriptor())){byte[] b=new byte[32768];int n;while((n=in.read(b))!=-1){if(cancel.isCanceled()||session.canceled){cb.onWriteCancelled();return;}out.write(b,0,n);}}if(cancel.isCanceled())cb.onWriteCancelled();else cb.onWriteFinished(actual.toArray(new PageRange[0]));
   }catch(Exception e){if(cancel.isCanceled()||session.canceled)cb.onWriteCancelled();else{cb.onWriteFailed(e.getMessage());ui.post(()->error(new IOException("Print/PDF write failed: "+(e.getMessage()==null?"Unknown print error":e.getMessage()),e)));}}finally{if(f!=null)f.delete();try{destination.close();}catch(IOException ignored){}}});}
  @Override public void onFinish(){ui.post(()->session.release());}
 }
 private static final class SizeSample extends View{
  private final AppPalette palette;
  private final Paint paper=new Paint(Paint.ANTI_ALIAS_FLAG);
  private final Paint ink=new Paint(Paint.ANTI_ALIAS_FLAG);
  private double points=18;

  SizeSample(Context context,AppPalette palette){
   super(context);
   this.palette=palette;
   setContentDescription("Sample page. Text grows and fewer lines fit as print size increases.");
  }

  void setPoints(double value){
   if(Double.isFinite(value))points=Math.max(8,Math.min(48,value));
   invalidate();
  }

  @Override protected void onDraw(Canvas canvas){
   super.onDraw(canvas);
   float density=getResources().getDisplayMetrics().density;
   canvas.drawColor(palette.panel);
   float maxHeight=Math.max(0,getHeight()-dp(8,density));
   float pageHeight=Math.min(dp(128,density),maxHeight);
   float pageWidth=pageHeight*.707f;
   float availableWidth=Math.max(0,getWidth()-dp(16,density));
   if(pageWidth>availableWidth&&pageWidth>0){
    float scale=availableWidth/pageWidth;
    pageWidth*=scale;
    pageHeight*=scale;
   }
   if(pageWidth<=0||pageHeight<=0)return;
   float left=(getWidth()-pageWidth)*.5f;
   float top=(getHeight()-pageHeight)*.5f;
   paper.setColor(Color.WHITE);
   paper.setStyle(Paint.Style.FILL);
   canvas.drawRect(left,top,left+pageWidth,top+pageHeight,paper);
   paper.setColor(palette.track);
   paper.setStyle(Paint.Style.STROKE);
   paper.setStrokeWidth(Math.max(1,dp(1,density)));
   canvas.drawRect(left,top,left+pageWidth,top+pageHeight,paper);

   float padding=pageWidth*.12f;
   float contentWidth=Math.max(1,pageWidth-2*padding);
   float textSize=Math.max(dp(4,density),dp(8,density)*(float)(points/18.0));
   ink.setColor(Color.BLACK);
   ink.setTypeface(Typeface.create("serif",Typeface.NORMAL));
   ink.setTextAlign(Paint.Align.RIGHT);
   String hebrew="בְּרֵאשִׁית";
   ink.setTextSize(Math.min(textSize,textSize*contentWidth/Math.max(1,ink.measureText(hebrew))));
   float baseline=top+padding+ink.getTextSize();
   canvas.drawText(hebrew,left+pageWidth-padding,baseline,ink);
   float lineHeight=textSize*1.65f;
   String[] english={"In the beginning","words continue here","and fill the page"};
   ink.setTextAlign(Paint.Align.LEFT);
   for(String line:english){
    float fitted=Math.min(textSize,textSize*contentWidth/Math.max(1,ink.measureText(line)));
    ink.setTextSize(fitted);
    baseline+=lineHeight;
    if(baseline>top+pageHeight-padding)break;
    canvas.drawText(line,left+padding,baseline,ink);
   }
   paper.setStyle(Paint.Style.FILL);
  }

  private static float dp(float value,float density){return value*density;}
 }

 private static final class ZoomPage extends View{
  Bitmap bitmap;float zoom=1,dx=0,dy=0,lastX,lastY;boolean multi,disposed;
  final ScaleGestureDetector detector;
  final AppPalette palette;
  final Paint display=new Paint(Paint.FILTER_BITMAP_FLAG);
  ZoomPage(Context c,AppPalette palette){super(c);this.palette=palette;
   float[] matrix=new float[20];
   float[] weights={.2126f,.7152f,.0722f};
   int[] foreground={Color.red(palette.ink),Color.green(palette.ink),Color.blue(palette.ink)};
   int[] background={Color.red(palette.background),Color.green(palette.background),Color.blue(palette.background)};
   for(int row=0;row<3;row++){
    float difference=(background[row]-foreground[row])/255f;
    for(int channel=0;channel<3;channel++)matrix[row*5+channel]=difference*weights[channel];
    matrix[row*5+4]=foreground[row];
   }
   matrix[18]=1f;
   display.setColorFilter(new ColorMatrixColorFilter(matrix));setContentDescription("PDF preview. Pinch to magnify without changing print text size. Drag to pan.");detector=new ScaleGestureDetector(c,new ScaleGestureDetector.SimpleOnScaleGestureListener(){public boolean onScale(ScaleGestureDetector d){float old=zoom;zoom=Math.max(1,Math.min(6,zoom*d.getScaleFactor()));dx=d.getFocusX()-(d.getFocusX()-dx)*zoom/old;dy=d.getFocusY()-(d.getFocusY()-dy)*zoom/old;invalidate();return true;}});}
  void setPage(Bitmap b){if(disposed){b.recycle();return;}if(bitmap!=null)bitmap.recycle();bitmap=b;zoom=1;dx=dy=0;invalidate();}
  void dispose(){disposed=true;if(bitmap!=null){bitmap.recycle();bitmap=null;}}
  @Override protected void onDraw(Canvas canvas){super.onDraw(canvas);canvas.drawColor(palette.panel);if(bitmap==null)return;float fit=Math.min((float)getWidth()/bitmap.getWidth(),(float)getHeight()/bitmap.getHeight());canvas.save();canvas.translate(dx,dy);canvas.scale(zoom*fit,zoom*fit);canvas.drawBitmap(bitmap,0,0,display);canvas.restore();}
  @Override public boolean onTouchEvent(MotionEvent e){detector.onTouchEvent(e);if(e.getActionMasked()==MotionEvent.ACTION_DOWN){lastX=e.getX();lastY=e.getY();multi=false;}if(e.getPointerCount()>1)multi=true;if(e.getActionMasked()==MotionEvent.ACTION_MOVE&&!detector.isInProgress()&&!multi){dx+=e.getX()-lastX;dy+=e.getY()-lastY;invalidate();}lastX=e.getX();lastY=e.getY();return true;}
 }
 void close(){closed=true;if(editorDialog!=null&&editorDialog.isShowing())editorDialog.dismiss();for(Session s:new ArrayList<>(sessions))s.release();worker.shutdown();}
}
