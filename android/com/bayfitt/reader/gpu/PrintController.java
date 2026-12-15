package com.bayfitt.reader.gpu;

import android.app.*;
import android.content.*;
import android.graphics.*;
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
 private String sectionLabel(String ordinal){if(libraryMetadata==null)return ordinal;try{return libraryMetadata.getJSONArray("sections").getJSONObject(Integer.parseInt(ordinal)-1).getString("ref");}catch(Exception e){return libraryMetadata.optJSONArray("sections").optJSONObject(0).optString("ref");}}
 private int sectionNumber(String text)throws Exception{if(libraryMetadata==null)return Integer.parseInt(text);JSONArray sections=libraryMetadata.getJSONArray("sections");int found=-1;for(int n=0;n<sections.length();n++){JSONObject s=sections.getJSONObject(n);if(s.getString("ref").equalsIgnoreCase(text.trim()))return n+1;if(s.getString("address").equalsIgnoreCase(text.trim())){if(found>=0)throw new IOException("Use the full nested section reference to disambiguate this address");found=n;}}if(found>=0)return found+1;throw new IOException("Choose an existing section/daf reference in this work");}
 private void error(Throwable e){if(!closed)dialog().setTitle("Print / Save PDF").setMessage(e.getMessage()==null?"Print preparation failed":e.getMessage()).setPositiveButton("Close",null).show();}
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
 private Button button(String text,Runnable r){Button b=new Button(a);b.setText(text);b.setOnClickListener(v->r.run());return b;}
 private String[] bookNames(){LinkedHashSet<String> b=new LinkedHashSet<>();for(JSONObject e:catalog)b.add(e.optString("book"));return b.toArray(new String[0]);}
 private int chapterIndex(String book,int ch){for(int i=0;i<catalog.size();i++)if(catalog.get(i).optString("book").equals(book)&&catalog.get(i).optInt("chapter")==ch)return i;return -1;}

 void showInline(LinearLayout host,String currentBook,String ch,String verse,float readingSize,int readingMask,ServerOrigin origin){
  if(closed)return;
  menuHost=host;
  try{JSONObject initial=new JSONObject(prefs.getString("last","{}"));if(!Arrays.asList(bookNames()).contains(initial.optString("startBook",currentBook))||!Arrays.asList(bookNames()).contains(initial.optString("endBook",currentBook))){initial.put("startBook",currentBook);initial.put("endBook",currentBook);initial.put("startCh",Integer.parseInt(ch));initial.put("endCh",Integer.parseInt(ch));initial.put("startV",Integer.parseInt(verse));initial.put("endV",0);}if(!initial.has("size"))initial.put("size",Math.max(8,Math.min(48,readingSize)));if(!initial.has("columns")){JSONArray cols=new JSONArray();for(int i=0;i<3;i++)cols.put((readingMask&(1<<i))!=0);initial.put("columns",cols);}showEditor(initial,currentBook,ch,verse,origin);}catch(Exception e){error(e);}
 }
 private void showEditor(JSONObject init,String book,String ch,String verse,ServerOrigin origin)throws Exception{
  LinearLayout form=column();
  menuHost.removeAllViews();
  menuHost.addView(form);
  label(form,"Source: "+(origin.usesPrivateWire()?"Private hub":origin.hostLabel)+". This print job keeps this origin when the reader changes servers.");
  label(form,"Print stays black on white. Binding controls mirrored margins; footers always keep Hebrew left and English right. Dimensions and margins are points (72 pt = 1 inch). Preview pinch only magnifies.");
  String[] names=bookNames();
  Spinner startBook=spinner(form,"From book",names,Arrays.asList(names).indexOf(init.optString("startBook",book)));
  EditText startCh=field(form,libraryMetadata==null?"From chapter":"From section / daf (full reference or unique address)",sectionLabel(init.optString("startCh",ch)));EditText startV=field(form,libraryMetadata==null?"From verse":"From paragraph in section",init.optString("startV",verse));
  Spinner endBook=spinner(form,"Through book",names,Arrays.asList(names).indexOf(init.optString("endBook",book)));
  EditText endCh=field(form,libraryMetadata==null?"Through chapter":"Through section / daf",sectionLabel(init.optString("endCh",ch)));EditText endV=field(form,libraryMetadata==null?"Through verse (0 = last verse of chapter)":"Through paragraph (0 = last in section)",init.optString("endV","0"));
  form.addView(button("Whole supported book (selected From book)",()->{String b=startBook.getSelectedItem().toString();int last=1;for(JSONObject e:catalog)if(e.optString("book").equals(b))last=Math.max(last,e.optInt("chapter"));endBook.setSelection(startBook.getSelectedItemPosition());startCh.setText(sectionLabel("1"));startV.setText("1");endCh.setText(sectionLabel(""+last));endV.setText("0");}));
  Spinner family=spinner(form,"Document font families (including footer)",new String[]{"Sans","Serif"},init.optBoolean("serif",false)?1:0);
  Spinner binding=spinner(form,"Binding",new String[]{"Left-bound","Right-bound"},init.optBoolean("right_bound",false)?1:0);
  Spinner paper=spinner(form,"Paper preset",PAPERS,init.optInt("paper",0));
  EditText width=field(form,"Paper width (pt)",""+init.optDouble("width",612));EditText height=field(form,"Paper height (pt)",""+init.optDouble("height",792));
  final boolean[] firstPaper={true};paper.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener(){public void onItemSelected(AdapterView<?> p,View v,int n,long id){if(firstPaper[0]){firstPaper[0]=false;return;}if(n<SIZES.length-1){width.setText(""+SIZES[n][0]);height.setText(""+SIZES[n][1]);}}public void onNothingSelected(AdapterView<?> p){}});
  Spinner orientation=spinner(form,"Orientation",new String[]{"Portrait","Landscape"},init.optBoolean("landscape",false)?1:0);
  EditText size=field(form,"Default print text size (8–48 pt)",""+init.optDouble("size",18));
  EditText overrides=field(form,"Per-page text overrides, e.g. 2:22,4:16 (repaginates)",init.optString("overrideText",""));
  String[] marginNames={"top","bottom","inside","outside","gutter"};EditText[] margins=new EditText[5];double[] defaults={36,36,24,24,0};for(int i=0;i<5;i++)margins[i]=field(form,marginNames[i].equals("gutter")?"Extra spine gutter (pt)":marginNames[i]+" margin (pt)",""+init.optDouble(marginNames[i],defaults[i]));
  final boolean[] cols={true,true,true};JSONArray colInit=init.optJSONArray("columns");for(int i=0;i<3;i++)if(colInit!=null)cols[i]=colInit.optBoolean(i,true);
  if(!cols[0]&&!cols[1]&&!cols[2])cols[0]=true;
  for(int i=0;i<3;i++){final int n=i;Switch s=new Switch(a);s.setText(new String[]{"Hebrew","Transliteration","English"}[i]);s.setChecked(cols[i]);s.setOnCheckedChangeListener((v,on)->{cols[n]=on;if(!cols[0]&&!cols[1]&&!cols[2]){s.setChecked(true);Toast.makeText(a,"Keep at least one print column visible",Toast.LENGTH_SHORT).show();}});form.addView(s);}
  EditText presetName=field(form,"Preset name","");
  final java.util.concurrent.Callable<JSONObject> settings=()->{JSONObject s=new JSONObject();s.put("startBook",startBook.getSelectedItem());s.put("startCh",sectionNumber(startCh.getText().toString()));s.put("startV",Integer.parseInt(startV.getText().toString()));s.put("endBook",endBook.getSelectedItem());s.put("endCh",sectionNumber(endCh.getText().toString()));s.put("endV",Integer.parseInt(endV.getText().toString()));s.put("serif",family.getSelectedItemPosition()==1);s.put("right_bound",binding.getSelectedItemPosition()==1);s.put("paper",paper.getSelectedItemPosition());s.put("width",Double.parseDouble(width.getText().toString()));s.put("height",Double.parseDouble(height.getText().toString()));s.put("landscape",orientation.getSelectedItemPosition()==1);s.put("size",Double.parseDouble(size.getText().toString()));for(int i=0;i<5;i++)s.put(marginNames[i],Double.parseDouble(margins[i].getText().toString()));JSONArray cc=new JSONArray();for(boolean c:cols)cc.put(c);s.put("columns",cc);String ot=overrides.getText().toString().trim();s.put("overrideText",ot);JSONObject oo=new JSONObject();if(!ot.isEmpty())for(String pair:ot.split(",")){String[] v=pair.trim().split(":");if(v.length!=2)throw new IOException("Use page:size for overrides");int pn=Integer.parseInt(v[0].trim());double ps=Double.parseDouble(v[1].trim());if(pn<1||ps<8||ps>48)throw new IOException("Override page must be positive; size 8–48 pt");oo.put(""+pn,ps);}s.put("overrides",oo);if(a instanceof MainActivity)((MainActivity)a).addPrintLayout(s);return s;};
  Spinner preset=spinner(form,"Saved presets",new String[]{"Choose a print preset"},0);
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
      try{showEditor(presets.load(namesList.get(index)),book,ch,verse,origin);}catch(Exception e){error(e);}
     }
     public void onNothingSelected(AdapterView<?> parent){}
    });
   }catch(Exception e){error(e);}
  };
  resetPresets.run();
  form.addView(button("Save named preset",()->{
   try{
    String name=presetName.getText().toString();
    JSONObject ready=settings.call();
    validateRange(ready);
    presets.save(name,ready);
    resetPresets.run();
    Toast.makeText(a,"Preset saved",Toast.LENGTH_SHORT).show();
   }catch(Exception e){error(e);}
  }));
  form.addView(button("Build PDF preview",()->{
   try{JSONObject s=settings.call();validateRange(s);prefs.edit().putString("last",s.toString()).apply();prepare(s,origin);}
   catch(Exception e){error(e);}
  }));
 }
 private int[] validateRange(JSONObject s)throws Exception{int first=chapterIndex(s.getString("startBook"),s.getInt("startCh")),last=chapterIndex(s.getString("endBook"),s.getInt("endCh"));if(first<0||last<first||s.getInt("startV")<1||s.getInt("endV")<0||(first==last&&s.getInt("endV")!=0&&s.getInt("endV")<s.getInt("startV")))throw new IOException("Choose an ordered range of existing sections in this work");if(last-first+1>4096)throw new IOException("This job exceeds 4096 sections. Choose a smaller range.");return new int[]{first,last};}
 private final class Session {
  final File root;final long job;final JSONObject settings;final ServerOrigin origin;final int[] range;final PreparationProgress progress;volatile boolean canceled;boolean released;volatile HttpURLConnection active;JSONObject snapshot;boolean remote,localSourcesReady;String backendNotice="";
  Session(JSONObject settings,ServerOrigin origin,int[] range,PreparationProgress progress)throws Exception{this.settings=new JSONObject(settings.toString());this.origin=origin;this.range=range.clone();this.progress=progress;root=new File(a.getCacheDir(),"reader-print-"+UUID.randomUUID());job=PrintBridge.create(root.getAbsolutePath());if(job==0)throw new IOException("Could not create private print workspace");sessions.add(this);}
  void cancel(){canceled=true;progress.close();PrintBridge.cancel(job);HttpURLConnection c=active;if(c!=null)c.disconnect();}
  void release(){if(released)return;released=true;cancel();worker.execute(()->PrintBridge.release(job));sessions.remove(this);}
  boolean stopped(){return canceled||closed;}
  OwnerFetch.Control control(){return new OwnerFetch.Control(){public boolean canceled(){return stopped();}public void opened(HttpURLConnection c){active=c;if(stopped())c.disconnect();}};}
  void prepareRemote(JSONObject s)throws Exception{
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
   useSettings(s);
   if(remote){try{JSONObject result=remoteMetadata(s);progress.step(2,"layout complete · "+result.getInt("pages")+" pages");return result;}catch(Exception failure){if(stopped())throw failure;remote=false;backendNotice="Server rendering failed; this PDF is being rendered on this device.";}}
   return localBuild(s);
  }
  File pdf(JSONObject sourceSnapshot,int[] pages,String name)throws Exception{
   if(stopped())throw new IOException("Canceled");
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
  try{PdfRenderer renderer=new PdfRenderer(ParcelFileDescriptor.open(pdf,ParcelFileDescriptor.MODE_READ_ONLY));if(session.remote&&renderer.getPageCount()!=session.snapshot.getInt("pages"))throw new IOException("Server PDF page count differs from its layout metadata");LinearLayout box=column();if(!session.backendNotice.isEmpty())label(box,session.backendNotice);JSONArray notices=session.snapshot.optJSONArray("notices");if(notices!=null&&notices.length()>0){label(box,"Some verses use independent source columns at this paper width and text size. Reduce print size or widen paper to restore paired rows.");box.addView(button("Which verses?",()->layoutNotices(notices)));}TextView info=label(box,"Exact PDF preview · pinch to magnify, drag to pan. Print size changes in settings rebuild pagination.");ZoomPage image=new ZoomPage(a,a instanceof MainActivity?((MainActivity)a).currentPalette():new AppPalette(new AppearanceSettings.Profile()));box.addView(image,new LinearLayout.LayoutParams(-1,0,1));LinearLayout nav=new LinearLayout(a);final int[] page={0};final boolean[] printing={false};
   Runnable render=()->{int n=page[0];info.setText("PDF page "+(n+1)+" of "+renderer.getPageCount()+" · "+ProgressUnits.bytes(pdf.length())+" · pinch magnifies only");worker.execute(()->{try{Bitmap bitmap; synchronized(renderer){PdfRenderer.Page p=renderer.openPage(n);float scale=Math.min(2f,1400f/p.getWidth());bitmap=Bitmap.createBitmap(Math.round(p.getWidth()*scale),Math.round(p.getHeight()*scale),Bitmap.Config.ARGB_8888);bitmap.eraseColor(Color.WHITE);p.render(bitmap,null,null,PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY);p.close();}ui.post(()->image.setPage(bitmap));}catch(Exception e){ui.post(()->error(e));}});};
   nav.addView(button("Previous",()->{if(page[0]>0){page[0]--;render.run();}}));nav.addView(button("Next",()->{if(page[0]+1<renderer.getPageCount()){page[0]++;render.run();}}));nav.addView(button("Fit page",()->{image.zoom=1;image.dx=image.dy=0;image.invalidate();}));box.addView(nav);
   AlertDialog dialog=dialog().setTitle("Native PDF preview").setView(box).setNegativeButton("Close",null).setNeutralButton("Change settings",(d,w)->{try{showEditor(session.settings,session.settings.optString("startBook"),session.settings.optString("startCh"),session.settings.optString("startV"),session.origin);}catch(Exception e){error(e);}}).setPositiveButton("Print / Save PDF",(d,w)->{printing[0]=true;launchPrint(session);}).create();
   dialog.setOnDismissListener(d->{Runnable cleanup=()->{synchronized(renderer){renderer.close();}};if(worker.isShutdown())cleanup.run();else worker.execute(cleanup);image.dispose();if(!printing[0])session.release();});dialog.show();theme(dialog);dialog.getWindow().setLayout(-1,(int)(a.getResources().getDisplayMetrics().heightPixels*.9));render.run();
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
    if(Math.abs(s.getDouble("width")-snapshot.getDouble("width"))>.1||Math.abs(s.getDouble("height")-snapshot.getDouble("height"))>.1){JSONObject previous=snapshot;snapshot=session.build(s);if(previous.has("snapshot"))PrintBridge.dropSnapshot(session.job,previous.getLong("snapshot"));session.snapshot=snapshot;}
    if(cancel.isCanceled()){cb.onLayoutCancelled();return;}int preset=8;double shortSide=Math.min(s.getDouble("width"),s.getDouble("height")),longSide=Math.max(s.getDouble("width"),s.getDouble("height"));for(int i=0;i<SIZES.length-1;i++)if(Math.abs(shortSide-SIZES[i][0])<.2&&Math.abs(longSide-SIZES[i][1])<.2)preset=i;s.put("paper",preset);prefs.edit().putString("last",s.toString()).apply();cb.onLayoutFinished(new PrintDocumentInfo.Builder("Private-Reader.pdf").setContentType(PrintDocumentInfo.CONTENT_TYPE_DOCUMENT).setPageCount(snapshot.getInt("pages")).build(),old==null||!attrs.equals(old));
   }catch(Exception e){if(cancel.isCanceled())cb.onLayoutCancelled();else cb.onLayoutFailed(e.getMessage());}});}
  @Override public void onWrite(PageRange[] ranges,ParcelFileDescriptor destination,CancellationSignal cancel,WriteResultCallback cb){final JSONObject selectedSnapshot=snapshot;cancel.setOnCancelListener(()->PrintBridge.cancel(session.job));worker.execute(()->{File f=null;try{if(cancel.isCanceled()||session.canceled){cb.onWriteCancelled();return;}PrintBridge.reset(session.job);if(cancel.isCanceled()){PrintBridge.cancel(session.job);cb.onWriteCancelled();return;}int count=selectedSnapshot.getInt("pages");ArrayList<Integer> selected=new ArrayList<>();ArrayList<PageRange> actual=new ArrayList<>();for(int n=0;n<count;n++)for(PageRange r:ranges)if(n>=r.getStart()&&n<=r.getEnd()){selected.add(n+1);actual.add(new PageRange(n,n));break;}if(selected.isEmpty())throw new IOException("No requested pages");int[] ns=new int[selected.size()];for(int i=0;i<ns.length;i++)ns[i]=selected.get(i);f=session.pdf(selectedSnapshot,ns,"selected-"+UUID.randomUUID()+".pdf");if(session.snapshot!=null&&session.snapshot.has("snapshot"))snapshot=session.snapshot;try(InputStream in=new FileInputStream(f);OutputStream out=new FileOutputStream(destination.getFileDescriptor())){byte[] b=new byte[32768];int n;while((n=in.read(b))!=-1){if(cancel.isCanceled()||session.canceled){cb.onWriteCancelled();return;}out.write(b,0,n);}}if(cancel.isCanceled())cb.onWriteCancelled();else cb.onWriteFinished(actual.toArray(new PageRange[0]));
   }catch(Exception e){if(cancel.isCanceled()||session.canceled)cb.onWriteCancelled();else cb.onWriteFailed(e.getMessage());}finally{if(f!=null)f.delete();try{destination.close();}catch(IOException ignored){}}});}
  @Override public void onFinish(){ui.post(()->session.release());}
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
 void close(){closed=true;for(Session s:new ArrayList<>(sessions))s.release();worker.shutdown();}
}
