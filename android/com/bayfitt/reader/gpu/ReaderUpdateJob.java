package com.bayfitt.reader.gpu;

import android.app.job.JobParameters;
import android.app.job.JobService;
import android.os.Handler;
import android.os.Looper;
import android.util.SparseArray;
import java.util.concurrent.Future;

public final class ReaderUpdateJob extends JobService {
    private final Handler ui=new Handler(Looper.getMainLooper());
    private final SparseArray<Running> running=new SparseArray<>();

    @Override public boolean onStartJob(JobParameters job) {
        int id=job.getJobId();
        Running work=new Running();
        running.put(id,work);
        work.future=ReaderUpdates.get(this).run(id,work.work,retry->ui.post(()->{
            if(running.get(id)==work) {
                running.remove(id);
                jobFinished(job,retry);
            }
        }));
        return true;
    }

    @Override public boolean onStopJob(JobParameters job) {
        Running work=running.get(job.getJobId());
        running.remove(job.getJobId());
        if(work!=null){work.work.stop();work.future.cancel(true);}
        return job.getJobId()==ReaderUpdates.DOWNLOAD;
    }

    private static final class Running {
        final ReaderUpdates.Work work=new ReaderUpdates.Work();
        Future<?> future;
    }
}
