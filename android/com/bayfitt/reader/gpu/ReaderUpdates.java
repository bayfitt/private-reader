package com.bayfitt.reader.gpu;

import android.app.Activity;
import android.app.PendingIntent;
import android.app.job.JobInfo;
import android.app.job.JobScheduler;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInfo;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.provider.Settings;
import org.json.JSONObject;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.lang.ref.WeakReference;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicLong;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

final class ReaderUpdates {
    static final int PERIODIC=641, CHECK=642, DOWNLOAD=643, INSTALL=644, MANUAL_CHECK=645;
    private static final long IDLE=15*60_000L;
    private static final long MAX_APK=256L*1024*1024;
    private static final ExecutorService worker=Executors.newSingleThreadExecutor();
    private static ReaderUpdates instance;

    static synchronized ReaderUpdates get(Context app) {
        if(instance==null) instance=new ReaderUpdates(app.getApplicationContext());
        return instance;
    }

    private final Context app;
    private final WireReaderAccess access;
    private final SharedPreferences prefs;
    private final File apk;
    private final Handler ui=new Handler(Looper.getMainLooper());
    private final AtomicLong observerRevision=new AtomicLong();
    private WeakReference<Runnable> observer=new WeakReference<>(null);
    private volatile boolean visible;
    private volatile String status="";
    private volatile boolean progressVisible;
    private volatile long progressDone,progressTotal;
    private long lastProgressNotification;
    private Intent confirmation;
    private WeakReference<Activity> installingFrom=new WeakReference<>(null);

    private ReaderUpdates(Context app) {
        this.app=app;
        access=WireReaderAccess.forContext(app);
        prefs=app.getSharedPreferences("reader_updates",Context.MODE_PRIVATE);
        apk=new File(app.getFilesDir(),"reader-update.apk");
    }

    private JobScheduler jobs() {return app.getSystemService(JobScheduler.class);}

    void start() {
        // Old installs may already have a persisted periodic job. Respect the
        // switch after upgrade, including when an update endpoint is absent.
        if(!automatic()) {
            if(jobs().getPendingJob(PERIODIC)!=null) jobs().cancel(PERIODIC);
            return;
        }
        if(jobs().getPendingJob(PERIODIC)==null) jobs().schedule(job(PERIODIC)
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY).setPeriodic(6*60*60_000L).build());
        if(checkDue()) schedule(CHECK,0);
    }

    private boolean checkDue() {
        long last=prefs.getLong("last_attempt",prefs.getLong("last_check",0));
        long now=System.currentTimeMillis();
        return now<last || now-last>=30*60_000L;
    }

    private JobInfo.Builder job(int id) {
        return new JobInfo.Builder(id,new ComponentName(app,ReaderUpdateJob.class)).setPersisted(true);
    }

    private void schedule(int id,long delay) {
        if(jobs().getPendingJob(id)==null) jobs().schedule(job(id)
            .setRequiredNetworkType(id==DOWNLOAD?JobInfo.NETWORK_TYPE_UNMETERED:JobInfo.NETWORK_TYPE_ANY)
            .setMinimumLatency(delay).build());
    }

    void foreground(boolean on) {
        visible=on;
        if(on) start();
        else {
            prefs.edit().putLong("last_exit",System.currentTimeMillis()).apply();
            if(automatic()&&ready()) schedule(INSTALL,IDLE);
        }
    }

    void addressChanged() {
        jobs().cancel(DOWNLOAD);
        jobs().cancel(INSTALL);
        jobs().cancel(CHECK);
        jobs().cancel(MANUAL_CHECK);
        changed("");
        prefs.edit().remove("last_attempt").remove("last_check").apply();
        if(automatic()) schedule(CHECK,0);
    }

    boolean automatic() {return prefs.getBoolean("automatic",false);}

    void automatic(boolean enabled) {
        prefs.edit().putBoolean("automatic",enabled).apply();
        if(enabled) start();
        else {
            jobs().cancel(PERIODIC);
            jobs().cancel(CHECK);
            jobs().cancel(INSTALL);
            if(!prefs.getBoolean("manual",false)) jobs().cancel(DOWNLOAD);
        }
    }

    void checkNow() {schedule(MANUAL_CHECK,0);}

    void observe(Runnable refresh) {observer=new WeakReference<>(refresh);refresh.run();}

    private void changed(String value) {
        progressVisible=false;
        progressDone=0;
        progressTotal=0;
        status=value;
        notifyObserver();
    }

    private void byteProgress(String label,long done,long total,boolean force) {
        if(total<=0)return;
        long now=SystemClock.elapsedRealtime();
        if(force||now-lastProgressNotification>=250||done>=total) {
            lastProgressNotification=now;
            progressDone=Math.max(0,Math.min(done,total));
            progressTotal=total;
            progressVisible=true;
            status=label+" · "+ProgressUnits.transfer(progressDone,total)+" · "+progressPercent()+"%";
            notifyObserver();
        }
    }

    private void notifyObserver() {
        long revision=observerRevision.incrementAndGet();
        ui.post(()->{
            if(observerRevision.get()!=revision)return;
            Runnable refresh=observer.get();
            if(refresh!=null)refresh.run();
        });
    }

    String status() {
        return status.isEmpty()?(ready()?"Update ready to install":available()?"Update available":"Check for updates"):status;
    }

    boolean ready() {return apk.isFile()&&prefs.getBoolean("verified",false)&&available();}

    boolean progressVisible() {return progressVisible;}
    long progressDone() {return progressDone;}
    long progressTotal() {return progressTotal;}
    int progressPercent() {return ProgressUnits.percent(progressDone,progressTotal);}

    boolean available() {
        try{return access.settings().hubId.equals(prefs.getString("origin",""))
            && prefs.getInt("version",0)>installedVersion()&&!prefs.getBoolean("paused",true);}
        catch(Exception error){return false;}
    }

    void action(Activity activity) {
        if(!ready()) {
            prefs.edit().putBoolean("manual",true).apply();
            changed("Waiting for an unmetered connection");
            schedule(DOWNLOAD,0);
        } else if(!app.getPackageManager().canRequestPackageInstalls()) {
            activity.startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:"+app.getPackageName())));
        } else if(confirmation!=null) {
            Intent intent=confirmation;
            confirmation=null;
            activity.startActivity(intent);
        } else {
            installingFrom=new WeakReference<>(activity);
            prefs.edit().putBoolean("install_now",true).apply();
            jobs().cancel(INSTALL);
            schedule(INSTALL,0);
        }
    }

    java.util.concurrent.Future<?> run(int id,Work work,java.util.function.Consumer<Boolean> done) {
        return worker.submit(()->{
            boolean retry=false;
            try {execute(id,work);}
            catch(InterruptedException error){
                Thread.currentThread().interrupt();
                if(work.stopped())changed("");
            }
            catch(Exception error){
                if(!work.stopped()) {
                    changed(id==DOWNLOAD?"Download interrupted. Waiting to retry.":"Update check unavailable");
                    retry=id==DOWNLOAD;
                } else changed("");
            }
            finally{if(!work.stopped())done.accept(retry);}
        });
    }

    private void execute(int id,Work work) throws Exception {
        // PERIODIC and CHECK may both be queued at startup. One attempt is
        // sufficient, including a 404. A user-requested check is never gated.
        if((id==PERIODIC || id==CHECK) && (!automatic()||!checkDue()))return;
        WireReaderAccess.Settings selected=access.settings();
        if(selected.hubId.isEmpty()){changed("Set a signed Tor address to check for updates");return;}
        progressDone=0;
        progressTotal=1;
        progressVisible=true;
        status="Checking for updates… · 0 / 1 manifest · 0%";
        notifyObserver();
        prefs.edit().putLong("last_attempt",System.currentTimeMillis()).apply();
        Release release=check(selected,work);
        if(release.version<=installedVersion()||release.paused) {
            changed(release.paused?"Updates paused by the server":"App is up to date");
            return;
        }
        if(id==INSTALL) {
            changed("");
            boolean manual=prefs.getBoolean("install_now",false);
            if(ready()&&(manual||automatic())) install(release,manual,work);
            return;
        }
        if(id==DOWNLOAD && !ready()&&(automatic()||prefs.getBoolean("manual",false))) {
            if(!download(selected,release,work))return;
        }
        if(ready()) {
            changed("Update ready to install");
            if(automatic()&&!visible) schedule(INSTALL,remainingIdle());
        } else {
            changed("Update available · "+release.name);
            if(id!=DOWNLOAD&&automatic())schedule(DOWNLOAD,0);
        }
    }

    private Release check(WireReaderAccess.Settings selected,Work work) throws Exception {
        try(ReaderUpdatePipe pipe=new ReaderUpdatePipe(access,selected,"release",work)) {
            if(pipe.code()!=200)throw new IOException("Update service unavailable");
            ByteArrayOutputStream bytes=new ByteArrayOutputStream();
            InputStream in=pipe.input();
            byte[] buffer=new byte[1024];
            for(int read;(read=in.read(buffer))!=-1;) {
                if(bytes.size()+read>2048)throw new IOException("Invalid update metadata");
                bytes.write(buffer,0,read);
            }
            Release release=new Release(new JSONObject(bytes.toString("UTF-8")));
            if(access.settings()!=selected||work.stopped())throw new InterruptedException();
            boolean same=selected.hubId.equals(prefs.getString("origin",""))
                &&release.version==prefs.getInt("version",0)
                &&release.sha.equals(prefs.getString("digest",""));
            SharedPreferences.Editor saved=prefs.edit();
            if(!same) {
                if(apk.exists()&&!apk.delete())throw new IOException("Could not clear replaced update");
                saved.putBoolean("verified",false);
            }
            saved.putString("origin",selected.hubId).putString("digest",release.sha)
                .putInt("version",release.version).putBoolean("paused",release.paused)
                .putLong("last_check",System.currentTimeMillis()).apply();
            return release;
        }
    }

    private boolean download(WireReaderAccess.Settings selected,Release release,Work work) throws Exception {
        for(int attempt=0;;attempt++) {
            try{return transfer(selected,release,work);}
            catch(IOException error) {
                work.check();
                if(attempt>=1||!unmetered()||access.settings()!=selected)throw error;
                Thread.sleep(1500);
            }
        }
    }

    private boolean transfer(WireReaderAccess.Settings selected,Release release,Work work) throws Exception {
        if(apk.length()!=release.size) {
        String resource=release.version+"/"+release.sha;
        for(;;) {
            work.check();
            if(!unmetered())throw new IOException("Waiting for an unmetered connection");
            if(access.settings()!=selected)throw new InterruptedException();
            try(ReaderUpdatePipe join=new ReaderUpdatePipe(access,selected,"join/"+resource,work)) {
                int code=join.code();
                if(code==200)break;
                if(code!=202)throw new IOException("Update slot unavailable");
                changed("Waiting in update queue · "+join.header("X-Queue-Position"));
            }
            Thread.sleep(6000);
        }
        long size=apk.length();
        if(size>release.size && !apk.delete())throw new IOException("Could not reset update");
        long offset=apk.length();
        if(offset<release.size) {
            byteProgress("Downloading update",offset,release.size,true);
            try(ReaderUpdatePipe download=new ReaderUpdatePipe(access,selected,"apk/"+resource+"/"+offset,work)) {
                if(download.code()!=200 || !Long.toString(release.size-offset).equals(download.header("Content-Length")))
                    throw new IOException("Incorrect update transfer length");
                try(FileOutputStream out=new FileOutputStream(apk, true)) {
                    byte[] block=new byte[32768];
                    InputStream in=download.input();
                    for(long remaining=release.size-offset;remaining>0;) {
                        work.check();
                        if(!unmetered()||access.settings()!=selected)throw new IOException("Update connection changed");
                        int count=in.read(block,0,(int)Math.min(remaining,block.length));
                        if(count<0)throw new IOException("Incomplete update");
                        if(count==0)continue;
                        out.write(block,0,count);
                        offset+=count;
                        remaining-=count;
                        byteProgress("Downloading update",offset,release.size,false);
                    }
                    out.getFD().sync();
                }
            }
        }
        }
        if(!verify(release,work)) {
            if(!apk.delete()&&apk.exists())throw new IOException("Could not remove invalid APK");
            prefs.edit().putBoolean("manual",false).apply();
            changed("Update verification failed");
            return false;
        }
        work.check();
        if(access.settings()!=selected)throw new InterruptedException();
        prefs.edit().putBoolean("verified",true).putBoolean("manual",false).apply();
        return true;
    }

    private boolean unmetered() {
        ConnectivityManager manager=app.getSystemService(ConnectivityManager.class);
        Network network=manager.getActiveNetwork();
        NetworkCapabilities capabilities=manager.getNetworkCapabilities(network);
        return capabilities!=null&&capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED);
    }

    private int installedVersion() throws PackageManager.NameNotFoundException {
        return app.getPackageManager().getPackageInfo(app.getPackageName(),0).versionCode;
    }

    private static Signature[] signers(PackageInfo info) {
        if(Build.VERSION.SDK_INT>=28) return info.signingInfo==null?null:info.signingInfo.getApkContentsSigners();
        return info.signatures;
    }

    private boolean verify(Release release,Work work) throws Exception {
        if(apk.length()!=release.size)return false;
        MessageDigest digest=MessageDigest.getInstance("SHA-256");
        try(FileInputStream in=new FileInputStream(apk)) {
            long checked=0;
            byteProgress("Checking update hash",0,release.size,true);
            byte[] bytes=new byte[65536];
            for(int n;(n=in.read(bytes))!=-1;){
                work.check();
                digest.update(bytes,0,n);
                checked+=n;
                byteProgress("Checking update hash",checked,release.size,false);
            }
        }
        StringBuilder hex=new StringBuilder();
        for(byte b:digest.digest())hex.append(String.format(Locale.ROOT,"%02x",b&255));
        if(!release.sha.contentEquals(hex))return false;
        PackageManager manager=app.getPackageManager();
        int flags=Build.VERSION.SDK_INT>=28?PackageManager.GET_SIGNING_CERTIFICATES:PackageManager.GET_SIGNATURES;
        PackageInfo candidate=manager.getPackageArchiveInfo(apk.getAbsolutePath(),flags);
        Signature[] installed=signers(manager.getPackageInfo(app.getPackageName(),flags));
        return candidate!=null&&app.getPackageName().equals(candidate.packageName)
            &&candidate.versionCode==release.version&&candidate.versionCode>installedVersion()
            &&installed!=null&&installed.length>0&&Arrays.equals(installed,signers(candidate));
    }

    private long remainingIdle() {
        long elapsed=System.currentTimeMillis()-prefs.getLong("last_exit",System.currentTimeMillis());
        return visible?IDLE:Math.max(0,IDLE-Math.max(0,elapsed));
    }

    private void install(Release release,boolean manual,Work work) throws Exception {
        if(!manual&&(visible||remainingIdle()>0)){changed("Update ready to install");return;}
        PackageManager manager=app.getPackageManager();
        if(!manager.canRequestPackageInstalls()){changed("Allow update installation in Android");return;}
        if(!verify(release,work)){prefs.edit().putBoolean("verified",false).apply();changed("Update verification failed");return;}
        changed("Update ready to install");
        PackageInstaller installer=manager.getPackageInstaller();
        int previous=prefs.getInt("session",-1);
        if(previous>=0&&installer.getSessionInfo(previous)!=null) {
            if(!manual)return;
            installer.abandonSession(previous);
        }
        PackageInstaller.SessionParams options=new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        options.setAppPackageName(app.getPackageName());
        options.setSize(release.size);
        if(Build.VERSION.SDK_INT>=31)options.setRequireUserAction(manual
            ?PackageInstaller.SessionParams.USER_ACTION_REQUIRED:PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
        int id=installer.createSession(options);
        boolean committed=false;
        try(PackageInstaller.Session session=installer.openSession(id)) {
            try(FileInputStream in=new FileInputStream(apk);java.io.OutputStream out=session.openWrite("base.apk",0,release.size)) {
                byte[] block=new byte[32768];
                long written=0;
                byteProgress("Preparing Android installer",0,release.size,true);
                for(int n;(n=in.read(block))!=-1;) {
                    work.check();
                    out.write(block,0,n);
                    written+=n;
                    byteProgress("Preparing Android installer",written,release.size,false);
                }
                session.fsync(out);
            }
            work.check();
            if(!manual&&(!automatic()||visible)){changed("Update ready to install");return;}
            Intent result=new Intent(app,ReaderUpdateResult.class);
            int flags=PendingIntent.FLAG_UPDATE_CURRENT;
            if(Build.VERSION.SDK_INT>=31)flags|=PendingIntent.FLAG_MUTABLE;
            PendingIntent receiver=PendingIntent.getBroadcast(app,id,result,flags);
            prefs.edit().putInt("session",id).putBoolean("install_now",false).apply();
            session.commit(receiver.getIntentSender());
            committed=true;
            changed("Installing update");
        } finally {if(!committed)installer.abandonSession(id);}
    }

    void installResult(Intent result) {
        switch(result.getIntExtra(PackageInstaller.EXTRA_STATUS,PackageInstaller.STATUS_FAILURE)) {
            case PackageInstaller.STATUS_PENDING_USER_ACTION:
                confirmation=result.getParcelableExtra(Intent.EXTRA_INTENT);
                Activity activity=installingFrom.get();
                installingFrom.clear();
                if(confirmation!=null&&visible&&activity!=null&&!activity.isFinishing()) {
                    activity.startActivity(confirmation);
                    confirmation=null;
                }
                changed("Android confirmation required");
                break;
            case PackageInstaller.STATUS_SUCCESS:
                prefs.edit().remove("session").putBoolean("verified",false).apply();
                apk.delete();
                changed("App is up to date");
                break;
            default:
                prefs.edit().remove("session").apply();
                changed("Install update");
                break;
        }
    }

    static final class Work {
        private ReaderLocalConnection opened;
        private volatile boolean stopped;
        boolean stopped(){return stopped;}
        synchronized void open(ReaderLocalConnection connection) {
            opened=connection;
            if(stopped)connection.disconnect();
        }
        synchronized void stop(){stopped=true;if(opened!=null)opened.disconnect();}
        void check() throws InterruptedException {if(stopped||Thread.currentThread().isInterrupted())throw new InterruptedException();}
    }

    private static final class ReaderUpdatePipe implements AutoCloseable {
        final ReaderLocalConnection connection;
        ReaderUpdatePipe(WireReaderAccess access,WireReaderAccess.Settings selected,String path,Work work)throws IOException {
            connection=access.update(selected,path);
            work.open(connection);
        }
        int code() throws IOException{return connection.getResponseCode();}
        String header(String name){return connection.getHeaderField(name);}
        InputStream input() throws IOException{return connection.getInputStream();}
        @Override public void close(){connection.disconnect();}
    }

    private static final class Release {
        final int version;
        final long size;
        final String name,sha;
        final boolean paused;
        Release(JSONObject value) throws Exception {
            version=value.getInt("version_code");size=value.getLong("size");
            name=value.getString("version_name");sha=value.getString("sha256");paused=value.getBoolean("paused");
            if(version<1||size<1||size>MAX_APK||!sha.matches("[0-9a-f]{64}")||!name.matches("[0-9.]{1,32}"))
                throw new IOException("Invalid update metadata");
        }
    }
}
