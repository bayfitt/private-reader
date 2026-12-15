package com.bayfitt.reader.gpu;

// Separate test-only APK, signed with the same key as the unmodified release.
// No test entry point, control port or debug permission in the Reader APK.
import android.app.*;
import android.content.*;
import android.os.*;
import android.view.*;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.*;
import android.print.*;
import java.io.*;
import java.lang.reflect.*;
import java.net.HttpURLConnection;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.*;
import java.util.regex.Pattern;
import java.util.concurrent.atomic.AtomicReference;
import org.json.*;

public final class ReaderLab extends Instrumentation {
    private String mode, step = "start";
    private Activity activity;
    private File files;
    private final StringBuilder evidence = new StringBuilder();
    private static final OwnerFetch.Control CONTROL = new OwnerFetch.Control(){
        public boolean canceled(){return false;}
        public void opened(HttpURLConnection connection){}
    };
    private static Object field(Object who,String name) throws Exception {
        Field f=who.getClass().getDeclaredField(name);
        f.setAccessible(true);
        return f.get(who);
    }
    private static String hash(byte[] bytes) throws Exception {
        StringBuilder s=new StringBuilder();
        for(byte b: MessageDigest.getInstance("SHA-256").digest(bytes))s.append(String.format(Locale.ROOT,"%02x",b&255));
        return s.toString();
    }
    private static void verify(boolean ok,String label) {
        if(!ok)throw new AssertionError(label);
    }
    private static String trace() throws Exception {
        Method m=WireReaderAccess.class.getDeclaredMethod("diagnosticsNative");
        m.setAccessible(true);
        return (String)m.invoke(null);
    }
    private static String read(File f)throws Exception{
        return new String(Files.readAllBytes(f.toPath()),StandardCharsets.UTF_8);
    }
    private void pass(String label){
        evidence.append("PASS ").append(label).append("\n");
        Bundle b=new Bundle(); b.putString("stage",label); sendStatus(1,b);
    }
    private interface Check { boolean ok() throws Exception; }
    private void await(String label, int seconds,Check c) throws Exception {
        step=label;
        long until=SystemClock.elapsedRealtime()+seconds*1000L;
        do {
            if(c.ok())return;
            Thread.sleep(150);
        } while(SystemClock.elapsedRealtime()<until);
        throw new AssertionError(label);
    }
    private Object uiField(String name) throws Exception {
        AtomicReference<Object> value=new AtomicReference<>();
        runOnMainSync(()->{try{value.set(field(activity,name));}catch(Exception e){value.set(e);}});
        if(value.get() instanceof Exception)throw (Exception)value.get();
        return value.get();
    }
    @Override public void onCreate(Bundle args){
        mode=args.getString("mode","first");
        super.onCreate(args);start();
    }
    @Override public void onStart(){
        Bundle b=new Bundle();
        try{
            execute();
            b.putString("outcome","PASS "+mode);
        }catch(Throwable t){
            // No arguments, JSON, keys or exception text are copied into results.
            StringBuilder where=new StringBuilder();
            for(Throwable e=t;e!=null;e=e.getCause()){
                where.append(e.getClass().getSimpleName()).append(" ");
                int n=0;
                for(StackTraceElement f:e.getStackTrace()){
                    if(n++>=4)break;
                    where.append(f.getMethodName()).append("@").append(f.getLineNumber()).append(" ");
                }
            }
            b.putString("outcome","FAIL "+mode+" "+step+" "+where);
        }
        try{ b.putString("transport",trace()); }catch(Throwable ignored){}
        b.putString("evidence",evidence.toString());
        finish(Activity.RESULT_OK,b);
    }
    private void verifyHeaders() throws Exception {
        step="response framing";
        Method parse=ReaderLocalConnection.class.getDeclaredMethod("parseResponse",byte[].class);
        parse.setAccessible(true);
        String start="HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n";
        String len="Content-Length: 2\r\n";
        for(String tail:new String[]{len,len+"Connection: close\r\nX-Content-Type-Options: nosniff\r\n",
                len+len,"Content-Length: 3\r\n","Content-Length: +2\r\n","Transfer-Encoding: chunked\r\n"+len}){
            ReaderLocalConnection response=new ReaderLocalConnection(null,null,new java.net.URL(OwnerFetch.ORIGIN));
            boolean valid=tail.equals(len)||tail.contains("nosniff");
            try {
                parse.invoke(response,(Object)(start+tail+"\r\n{}").getBytes(StandardCharsets.US_ASCII));
                verify(valid && response.getContentLengthLong()==2,"accepted invalid header or lost length");
                if(tail.contains("nosniff"))verify("nosniff".equals(response.getHeaderField("X-Content-Type-Options")),"last header");
            } catch(InvocationTargetException ex) {
                if(valid||!(ex.getCause() instanceof IOException))throw ex;
            }
        }
        pass("HTTP final header, length and negative framing cases");
    }
    private void execute() throws Exception {
        files=getTargetContext().getFilesDir();
        File state=new File(files,"wire");
        File device=new File(state,"device.bin"),lease=new File(state,"lease.bin");
        if(mode.equals("print-server")||mode.equals("print-fallback")){
            printRender(mode.equals("print-fallback"));
            return;
        }
        if(mode.startsWith("nat-")) {
            // A new Android process, with the previous identity and lease.
            // Invoke JNI directly so the offline cache cannot mask UDP failure.
            step="fresh process with enrolled identity";
            verify(device.isFile() && lease.isFile(),"missing enrollment");
            pass("device "+hash(Files.readAllBytes(device.toPath())));
            WireReaderAccess access=WireReaderAccess.forContext(getTargetContext());
            access.initialize();
            await("profile restore",15,()->!access.setupPending());
            verify(new JSONObject(read(new File(state,"active.json"))).isNull("token"),"retained invite");
            verifyContract(access.settings().hubId,false);
            if(mode.equals("nat-wan"))timeLiveReads(access.settings().hubId);
            verify(trace().contains("refreshing through Tor")&&trace().contains("hub confirmed=true"),
                   "missing two-sided rendezvous");
            pass("existing device reconnected to broker without an invite");
            return;
        }
        if(mode.equals("profile")) {
            verifyHeaders();
            step="local signed profile";
            verify(!device.exists(),"fresh APK data");
            WireReaderAccess access=WireReaderAccess.forContext(getTargetContext());
            access.initialize();
            await("profile setup",15,()->!access.setupPending());
            verify(device.isFile()&&access.settings().hubId.length()==64,"private storage");
            verify(!lease.exists()&&!trace().contains("Starting Tor"),"preflight contacted broker");
            pass("local signed profile, JNI and private storage");
            return;
        }
        boolean negative=mode.equals("wrong")||mode.equals("replay");
        boolean fresh=negative||mode.equals("first");
        verify(device.exists()!=fresh,"fresh data");
        step="launch";
        Intent i=new Intent(Intent.ACTION_MAIN).setClassName(getTargetContext(),"com.bayfitt.reader.gpu.MainActivity")
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK|Intent.FLAG_ACTIVITY_CLEAR_TASK);
        activity=startActivitySync(i);
        await("local profile",12,device::isFile);
        // Compare independent, randomly generated identities by a local digest only.
        pass("device "+hash(Files.readAllBytes(device.toPath())));
        if(negative){
            String expected=mode.equals("wrong")?"Restricted Tor discovery key rejected":"one-time invite has been used or rejected";
            await("explicit rejection",105,()->trace().contains(expected));
            await("visible refusal",4,()->WireReaderAccess.forContext(activity).statusText().contains(expected));
            pass("refusal displayed separately from network errors");
            verify(!lease.exists() && !trace().contains("WireGuard handshake complete"),"negative obtained lease");
            verify(uiField("libraryData")==null,"negative loaded real catalog");
            pass(mode.equals("wrong")?"unauthorized descriptor rejected":"authenticated broker refusal, no lease or catalog");
            return;
        }
        await("library screen",130,()->{
            if(uiField("libraryData")!=null)return true;
            String log=trace();
            if(WireReaderAccess.forContext(activity).status().snapshot().progress[
                    ReaderConnectionStatus.Step.CATALOG.ordinal()]==ReaderConnectionStatus.FAILED)
                throw new AssertionError("catalog failed");
            if(log.contains("timed out")||log.contains("rejected")||log.contains("Tor bootstrap failed")
                    ||log.contains("Tor rendezvous failed")||log.contains("registration or direct connection failed"))
                throw new AssertionError("explicit transport failure");
            return false;
        });
        JSONObject catalog=(JSONObject)uiField("libraryData");
        verify(catalog.getJSONArray("publicWorks").length()==6620,"catalog work count");
        pass("real catalog 6620");
        if(mode.equals("rotate")){rotate(); }
        if(!mode.equals("offline")){
            await("direct handshake",85,()->trace().contains("Direct WireGuard") && lease.isFile());
            boolean cached=mode.equals("cached");
            verify(trace().contains(cached?"cached lease":"X-Wing lease verified"),"route");
            if(cached)verify(!trace().contains("Starting Tor"),"cached invoked Tor");
            JSONObject active=new JSONObject(read(new File(state,"active.json")));
            verify(active.isNull("token"),"spent secret stored");
            try(BufferedReader in=new BufferedReader(new InputStreamReader(
                    getTargetContext().getAssets().open("bootstrap.json"),StandardCharsets.UTF_8))){
                StringBuilder text=new StringBuilder();
                for(String line;(line=in.readLine())!=null;)text.append(line);
                JSONObject asset=new JSONObject(text.toString());
                String expected=hash(("reader-"+asset.getString("token")).getBytes(StandardCharsets.US_ASCII))
                        .substring(0,24).toUpperCase(Locale.ROOT);
                verify(expected.equals(asset.getString("serial")),"asset serial");
                verify(mode.equals("rotate")!=expected.equals(active.getString("serial")),"active serial");
                pass("signed serial and active enrollment match");
            }
            pass(cached?"cached direct WireGuard without Tor":"registered over Tor, X-Wing, WireGuard, token removed");
        }
        WireReaderAccess wire=WireReaderAccess.forContext(activity);
        LibraryRepository repo=(LibraryRepository)uiField("library");
        ServerOrigin origin=wire.settings().origin;
        if(mode.equals("first") || mode.equals("cached") || mode.equals("rotate")){
            verifyContract(wire.settings().hubId,mode.equals("first"));
        }
        for(String[] ref:new String[][]{{"Genesis","Genesis 1"},{"Berakhot","Berakhot 2a"},
                {"Iggeres HaShmad","Iggeres HaShmad 1"},{"Iggeres HaShmad","Iggeres HaShmad 11"},
                {"Sefer Milchamot Hashem","Sefer Milchamot Hashem 1"},{"Sefer Milchamot Hashem","Sefer Milchamot Hashem 10"}}){
            step="open "+ref[1];
            JSONObject metadata=repo.metadata(origin,ref[0],CONTROL);
            int index=LibraryRepository.sectionIndex(metadata,ref[1]);
            verify(index>=0,"section");
            byte[] packet=repo.fetch(origin,metadata,index,CONTROL);
            JSONObject content=new JSONObject(LibraryBridge.verify(packet));
            verify(content.optBoolean("ok") && content.getJSONArray("verses").length()>0,"chapter decode");
            pass(ref[1]+" verified "+content.getJSONArray("verses").length()+" verses "+hash(packet));
        }
        step="rkyv";
        int count=0;
        File[] records=new File(files,"verified-reader-texts").listFiles();
        if(records!=null)for(File f:records){
            if(!f.getName().endsWith(".bin")) continue;
            try(FileInputStream in=new FileInputStream(f)){
                byte[] magic=new byte[8];
                if(in.read(magic)==8&&Arrays.equals(magic,"PRTCACHE".getBytes(StandardCharsets.US_ASCII))) count++;
            }
        }
        verify(count>=5,"verified cache files");
        pass("rkyv records "+count);
        if(mode.equals("offline")){
            // Wait through the cached UDP timeout so a background refresh
            // starting after the UI restored the saved catalog cannot hide.
            Thread.sleep(4000);
            verify(!trace().contains("Signed routes") && !trace().contains("Starting Tor")&&!trace().contains("WireGuard handshake complete")
                   && !trace().contains("WireGuard HTTP"),"offline traffic");
            pass("offline cached catalog and passages with both servers stopped");
        }
        // Exercise real UI search and a visible open, in addition to the exact
        // contract hash checks. The resulting frame can be captured by ADB.
        if(mode.equals("first")) display();
    }
    private void display()throws Exception{
        step="visible reader";
        JSONObject meta=((LibraryRepository)uiField("library")).metadata(
            WireReaderAccess.forContext(activity).settings().origin,"Iggeres HaShmad",CONTROL);
        Method open=activity.getClass().getDeclaredMethod("openSection",JSONObject.class,int.class,int.class);
        open.setAccessible(true);
        runOnMainSync(()->{try{open.invoke(activity,meta,0,1);}catch(Exception e){throw new RuntimeException(e);}});
        await("passage UI",20,()->Boolean.TRUE.equals(uiField("haveReading"))&&"Iggeres HaShmad".equals(uiField("activeBook")));
        Thread.sleep(1600);
        pass("visible Iggeres HaShmad 1");
        Thread.sleep(1750);
    }
    private void rotate()throws Exception{
        step="rotation UI";
        String uri;
        // Shell-owned temp file on a disposable AVD. Keep enrollment data out
        // of shared storage and command lines, including instrumentation arguments.
        try(InputStream in=new ParcelFileDescriptor.AutoCloseInputStream(
                getUiAutomation().executeShellCommand("cat /data/local/tmp/reader-next.uri"));
            BufferedReader br=new BufferedReader(new InputStreamReader(in,StandardCharsets.UTF_8))){
            uri=br.readLine();
            verify(uri!=null && br.readLine()==null,"staged URI");
        }
        String oldAddress=new JSONObject(read(new File(files,"wire/active.json"))).getString("onion");
        Method open=activity.getClass().getDeclaredMethod("openAddressSettings");
        open.setAccessible(true);
        Object panel=uiField("addressSettings");
        EditText input=(EditText)field(panel,"invitation");
        Button button=(Button)field(panel,"apply");
        runOnMainSync(()->{
            try{open.invoke(activity);}catch(Exception e){throw new RuntimeException(e);}
            input.setText(uri);
            button.performClick();
        });
        await("rotation enrollment",125,()->trace().contains("Tor address changed") &&
                trace().contains("X-Wing lease verified") && trace().contains("new lease") &&
                !new JSONObject(read(new File(files,"wire/active.json"))).getString("onion").equals(oldAddress));
        pass("Change Tor Address accepted signed rotation");
    }
    private JSONArray references()throws Exception{
        StringBuilder text=new StringBuilder();
        try(BufferedReader in=new BufferedReader(new InputStreamReader(
                getContext().getAssets().open("golden.json"), StandardCharsets.UTF_8))){
            for(String line;(line=in.readLine())!=null;)text.append(line);
        }
        JSONArray rows=new JSONObject(text.toString()).getJSONArray("results");
        verify(rows.length()==13,"reference count");
        return rows;
    }
    // Same four warm-up requests, 32 timed reads and one six-part catalog
    // as the Arti stream. Invoke JNI directly to prevent local cache hits.
    private void timeLiveReads(String hub)throws Exception{
        Method request=WireReaderAccess.class.getDeclaredMethod("requestNative",String.class,String.class);
        request.setAccessible(true);
        JSONArray rows=references(), pages=null;
        for(int i=0;i<42;i++){
            int index=i<36?i%4:i-32;
            JSONObject row=index<5?rows.getJSONObject(index==4?0:5+index):null;
            String id=row==null?pages.getJSONObject(index-5).getString("id"):null;
            if(id!=null)verify(id.matches("[0-9a-f]{32}"),"invalid catalog page id");
            String path=row==null?"/api/catalog/"+id+".json":row.getString("target");
            step="timed request "+i;
            long start=SystemClock.elapsedRealtime();
            byte[] raw=(byte[])request.invoke(null,hub,path);
            long elapsed=SystemClock.elapsedRealtime()-start;
            int k=0;
            while(k+3<raw.length&&!(raw[k]==13&&raw[k+1]==10&&raw[k+2]==13&&raw[k+3]==10))k++;
            verify(k+4<=raw.length && new String(raw,0,k,StandardCharsets.US_ASCII)
                    .startsWith("HTTP/1.1 200 "),"invalid timed response");
            byte[] body=Arrays.copyOfRange(raw,k+4,raw.length);
            String digest=hash(body);
            if(row!=null)verify(body.length==row.getInt("body_bytes")
                    &&digest.equals(row.getString("body_sha256")),"unexpected response");
            else verify(digest.startsWith(id),"catalog page fingerprint");
            if(index==4){
                pages=new JSONObject(new String(body,StandardCharsets.UTF_8)).getJSONArray("catalog");
                verify(pages.length()==5,"expected five pages");
            }
            pass("timing "+index+" "+body.length+" "+elapsed+" "+digest);
        }
    }
    private void verifyContract(String hub,boolean full)throws Exception{
        Method request=WireReaderAccess.class.getDeclaredMethod("requestNative",String.class,String.class);
        request.setAccessible(true);
        JSONArray rows=references();
        int count=0;
        for(int n=0;n<rows.length();n++){
            if(!full&&n!=0&&n!=2&&n!=5&&n!=7)continue;
            step="reference "+n;
            JSONObject row=rows.getJSONObject(n);
            byte[] raw=(byte[])request.invoke(null,hub,row.getString("target"));
            int k=0;
            while(k+3<raw.length&&!(raw[k]==13&&raw[k+1]==10&&raw[k+2]==13&&raw[k+3]==10))k++;
            verify(k+4<=raw.length,"headers");
            String header=new String(raw,0,k,StandardCharsets.US_ASCII);
            verify(header.startsWith("HTTP/1.1 "+row.getInt("status")+" "),"status");
            verify(header.contains("Content-Type: "+row.getString("content_type")+"\r\n"),"mime");
            verify(raw.length-k-4==row.getInt("body_bytes"),"bytes");
            verify(hash(Arrays.copyOfRange(raw,k+4,raw.length)).equals(row.getString("body_sha256")),"digest");
            count++;
        }
        pass("exact responses "+count);
    }

    private Button findButton(View view,String label){
        if(view instanceof Button && label.contentEquals(((Button)view).getText()))return (Button)view;
        if(view instanceof ViewGroup){ViewGroup group=(ViewGroup)view;for(int i=0;i<group.getChildCount();i++){Button found=findButton(group.getChildAt(i),label);if(found!=null)return found;}}
        return null;
    }
    private Object printSession()throws Exception{
        AtomicReference<Object> result=new AtomicReference<>();
        runOnMainSync(()->{try{
            Object list=field(activity,"printControllers");
            if(!(list instanceof List)||((List<?>)list).isEmpty())return;
            Object controller=((List<?>)list).get(((List<?>)list).size()-1);
            Object sessions=field(controller,"sessions");
            if(sessions instanceof List&&!((List<?>)sessions).isEmpty())
                result.set(((List<?>)sessions).get(((List<?>)sessions).size()-1));
        }catch(Exception e){result.set(e);}});
        if(result.get() instanceof Exception)throw (Exception)result.get();
        return result.get();
    }
    private boolean hasPrintBuildButton()throws Exception{
        AtomicReference<Boolean> found=new AtomicReference<>(false);
        runOnMainSync(()->{try{
            Object panel=field(activity,"printPanel");
            found.set(panel instanceof ViewGroup&&findButton((View)panel,"Build PDF preview")!=null);
        }catch(Exception e){found.set(false);}});
        return Boolean.TRUE.equals(found.get());
    }
    private static void collectUiText(AccessibilityNodeInfo node,StringBuilder out,int depth){
        if(node==null||depth>24||out.length()>8192)return;
        CharSequence text=node.getText(),description=node.getContentDescription();
        if(text!=null)out.append(text).append('\n');
        if(description!=null)out.append(description).append('\n');
        for(int i=0;i<node.getChildCount()&&out.length()<=8192;i++)collectUiText(node.getChild(i),out,depth+1);
    }
    private static String uiText(AccessibilityNodeInfo node){StringBuilder out=new StringBuilder();collectUiText(node,out,0);return out.toString();}
    private static boolean hasUiText(AccessibilityNodeInfo node,String label){return uiText(node).toLowerCase(Locale.ROOT).contains(label.toLowerCase(Locale.ROOT));}
    private static boolean clickUiText(AccessibilityNodeInfo node,String label){
        if(node==null)return false;
        CharSequence text=node.getText(),description=node.getContentDescription();
        boolean match=(text!=null&&text.toString().trim().equalsIgnoreCase(label))||
                (description!=null&&description.toString().trim().equalsIgnoreCase(label));
        if(match){
            AccessibilityNodeInfo current=node;
            for(int n=0;current!=null&&n<5;n++,current=current.getParent()){
                if(current.isClickable()&&current.performAction(AccessibilityNodeInfo.ACTION_CLICK))return true;
            }
            if(node.performAction(AccessibilityNodeInfo.ACTION_CLICK))return true;
        }
        for(int i=0;i<node.getChildCount();i++)if(clickUiText(node.getChild(i),label))return true;
        return false;
    }
    private static boolean setUiFilename(AccessibilityNodeInfo node,String value){
        if(node==null)return false;
        if(node.isEditable()){
            Bundle args=new Bundle();args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE,value);
            if(node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT,args))return true;
        }
        for(int i=0;i<node.getChildCount();i++)if(setUiFilename(node.getChild(i),value))return true;
        return false;
    }
    private String instrumentationShell(String command)throws Exception{
        ParcelFileDescriptor fd=getUiAutomation().executeShellCommand(command);
        try(InputStream in=new FileInputStream(fd.getFileDescriptor());ByteArrayOutputStream out=new ByteArrayOutputStream()){
            byte[] buffer=new byte[512];int n;while((n=in.read(buffer))!=-1&&out.size()<8192)out.write(buffer,0,n);
            return new String(out.toByteArray(),StandardCharsets.UTF_8);
        }
    }
    private boolean clickSystemControl(String name){
        AccessibilityNodeInfo root=getUiAutomation().getRootInActiveWindow();
        if(root==null || !"com.android.printspooler".equals(activePackage()))return false;
        for(AccessibilityNodeInfo found : root.findAccessibilityNodeInfosByViewId("com.android.printspooler:id/"+name)){
            for(AccessibilityNodeInfo n=found;n!=null;n=n.getParent()){
                if(n.isVisibleToUser() && n.isEnabled() && n.isClickable() &&
                        n.performAction(AccessibilityNodeInfo.ACTION_CLICK))return true;
            }
        }
        return false;
    }
    private boolean systemPreviewHasPages(){
        AccessibilityNodeInfo root=getUiAutomation().getRootInActiveWindow();
        if(!"com.android.printspooler".equals(activePackage()))return false;
        String text=uiText(root);
        return Pattern.compile("(?i)\\b(?:page\\s*)?1\\s*(?:of|/)\\s*[1-9][0-9]*\\b").matcher(text).find();
    }
    private boolean savedPdf()throws Exception{
        String dest="/sdcard/Download/readerlab-print-gate.pdf";
        return instrumentationShell("head -c 5 "+dest).startsWith("%PDF-")
                &&instrumentationShell("tail -c 20 "+dest).trim().endsWith("%%EOF");
    }
    private String activePackage(){
        AccessibilityNodeInfo root=getUiAutomation().getRootInActiveWindow();
        return root==null||root.getPackageName()==null?"":root.getPackageName().toString();
    }
    private boolean documentPickerVisible(){
        String pkg=activePackage();return pkg.startsWith("com.android.documentsui")||pkg.startsWith("com.google.android.documentsui");
    }
    private void printThroughSystem(String targetOrientation)throws Exception{
        if(!instrumentationShell("pm path com.android.printspooler").contains("package:")){
            pass("system print spooler unavailable");
            return;
        }
        android.accessibilityservice.AccessibilityServiceInfo info=getUiAutomation().getServiceInfo();
        info.flags|=android.accessibilityservice.AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS;
        getUiAutomation().setServiceInfo(info);
        await("tap Print / Save PDF",25,()->{
            AccessibilityNodeInfo node=getUiAutomation().getRootInActiveWindow();
            return hasUiText(node,"PDF page")&&clickUiText(node,"Print / Save PDF");
        });
        await("system print spooler preview",45,()->{
            AccessibilityNodeInfo root=getUiAutomation().getRootInActiveWindow();
            return "com.android.printspooler".equals(activePackage()) &&
                    (hasUiText(root,"Select a printer")||hasUiText(root,"Save as PDF"));
        });
        AccessibilityNodeInfo dest=getUiAutomation().getRootInActiveWindow();
        if(hasUiText(dest,"Select a printer")){
            verify(clickUiText(dest,"Select a printer"),"open print destination");
            await("choose Save as PDF",12,()->clickUiText(getUiAutomation().getRootInActiveWindow(),"Save as PDF"));
        }
        await("selected print output",25,()->{
            AccessibilityNodeInfo root=getUiAutomation().getRootInActiveWindow();
            return hasUiText(root,"Save as PDF")&&hasUiText(root,"Paper size");
        });
        Thread.sleep(900);
        if(!clickSystemControl("orientation_spinner")){
            verify(clickSystemControl("expand_collapse_handle")||clickUiText(getUiAutomation().getRootInActiveWindow(),"Expand handle"),"open system print options");
            await("print orientation selector",18,()->clickSystemControl("orientation_spinner"));
        }
        await("print orientation choice",15,()->clickUiText(getUiAutomation().getRootInActiveWindow(),targetOrientation));
        await("changed print orientation",15,()->{
            AccessibilityNodeInfo root=getUiAutomation().getRootInActiveWindow();
            return hasUiText(root,"Save as PDF") && hasUiText(root,targetOrientation);
        });
        Thread.sleep(600);
        if(hasUiText(getUiAutomation().getRootInActiveWindow(),"Collapse handle"))
            verify(clickSystemControl("expand_collapse_handle"),"close system print options");
        await("server-backed print preview layout",70,this::systemPreviewHasPages);
        pass("system print preview after layout");
        Thread.sleep(1500);
        await("Save as PDF action",30,()->clickSystemControl("print_button")||
                clickUiText(getUiAutomation().getRootInActiveWindow(),"Save to PDF"));
        step="system Save as PDF destination";
        await("system PDF destination",45,this::documentPickerVisible);
        await("system PDF filename field",20,()->setUiFilename(getUiAutomation().getRootInActiveWindow(),"readerlab-print-gate"));
        Thread.sleep(450);
        await("system PDF save button",15,()->clickUiText(getUiAutomation().getRootInActiveWindow(),"save"));
        await("system print write finished",90,this::savedPdf);
        pass("system print onLayout and onWrite completed");
    }
    private void printRender(boolean expectFallback)throws Exception{
        step=expectFallback?"local print fallback":"server print render";
        File state=new File(getTargetContext().getFilesDir(),"wire");
        verify(new File(state,"device.bin").isFile()&&new File(state,"lease.bin").isFile(),"print requires an enrolled Android identity");
        pass("device "+hash(Files.readAllBytes(new File(state,"device.bin").toPath())));
        WireReaderAccess access=WireReaderAccess.forContext(getTargetContext());
        access.initialize();
        await("print connection restored",20,()->!access.setupPending());
        Intent intent=new Intent(Intent.ACTION_MAIN).setClassName(getTargetContext(),"com.bayfitt.reader.gpu.MainActivity")
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK|Intent.FLAG_ACTIVITY_CLEAR_TASK);
        activity=startActivitySync(intent);
        await("print catalog",130,()->uiField("libraryData")!=null);
        display();
        Method open=activity.getClass().getDeclaredMethod("openPrint");
        open.setAccessible(true);
        runOnMainSync(()->{try{open.invoke(activity);}catch(Exception e){throw new RuntimeException(e);}});
        await("print form",15,()->hasPrintBuildButton());
        runOnMainSync(()->{
            try{
                Button build=findButton((View)field(activity,"printPanel"),"Build PDF preview");
                verify(build!=null,"print build button");
                build.performClick();
            }catch(Exception e){throw new RuntimeException(e);}
        });
        AtomicReference<Object> completed=new AtomicReference<>();
        await("print preview PDF",240,()->{
            Object session=printSession();
            if(session==null)return false;
            Object snapshot=field(session,"snapshot");
            File root=(File)field(session,"root");
            File[] pdfs=root.listFiles((dir,name)->name.startsWith("preview-")&&name.endsWith(".pdf"));
            if(!(snapshot instanceof JSONObject)||pdfs==null||pdfs.length==0)return false;
            completed.set(session);
            return true;
        });
        Object session=completed.get();
        JSONObject snapshot=(JSONObject)field(session,"snapshot");
        File root=(File)field(session,"root");
        File pdf=null;
        File[] pdfs=root.listFiles((dir,name)->name.startsWith("preview-")&&name.endsWith(".pdf"));
        if(pdfs!=null&&pdfs.length==1)pdf=pdfs[0];
        verify(pdf!=null&&pdf.isFile()&&pdf.length()>8&&pdf.length()<=12_000_000,"rendered PDF file");
        try(InputStream in=new FileInputStream(pdf)){
            byte[] magic=new byte[5];
            verify(in.read(magic)==5&&Arrays.equals(magic,"%PDF-".getBytes(StandardCharsets.US_ASCII)),"PDF signature");
        }
        boolean remote=field(session,"remote").equals(Boolean.TRUE);
        if(expectFallback){
            verify(!remote&&snapshot.optBoolean("remote")==false,"local renderer selected after server failure");
            verify(((String)field(session,"backendNotice")).contains("Server rendering failed"),"server failure reported before local fallback");
            pass("local print fallback pages="+snapshot.getInt("pages")+" bytes="+pdf.length()+" sha256="+hash(Files.readAllBytes(pdf.toPath())));
        }else{
            verify(remote&&snapshot.optBoolean("remote"),"server metadata selected");
            verify(snapshot.getInt("pages")>0&&snapshot.getDouble("width")>0&&snapshot.getDouble("height")>0,"server render metadata");
            pass("server metadata and PDF pages="+snapshot.getInt("pages")+" bytes="+pdf.length()+" sha256="+hash(Files.readAllBytes(pdf.toPath())));
            boolean initiallyLandscape=snapshot.getDouble("width")>snapshot.getDouble("height");
            printThroughSystem(initiallyLandscape?"Portrait":"Landscape");
        }
    }
}
