package com.bayfitt.reader.gpu;

import android.os.SystemClock;

import java.util.ArrayDeque;
import java.util.Locale;

/** Timings and labels for the visible log. Protocol logs stay out of this view. */
final class ReaderConnectionStatus {
    enum Step {
        CONNECT("Connection"), AUTHORIZE("Device access"), CATALOG("Catalog");

        final String title;

        Step(String title) { this.title = title; }
    }

    static final int WAITING = -1;
    static final int WORKING = -2;
    static final int FAILED = -3;
    static final int COMPLETE = 100;

    private final long started = SystemClock.elapsedRealtime();
    private final String[] labels = new String[Step.values().length];
    private final int[] progress = new int[labels.length];
    private final long[] stepStart = new long[labels.length];
    private final long[] stepEnd = new long[labels.length];
    private final ArrayDeque<String> log = new ArrayDeque<>();
    private boolean usingCachedCatalog;
    private Runnable observer;

    // The observer only posts to the UI queue. It must never wait for the UI.
    synchronized void observe(Runnable next) { observer = next; }
    synchronized boolean connected() { return progress[Step.CONNECT.ordinal()] == COMPLETE; }

    ReaderConnectionStatus() {
        for (Step step : Step.values()) {
            labels[step.ordinal()] = "Waiting";
            progress[step.ordinal()] = WAITING;
        }
    }

    synchronized void update(Step step, String label, int percent) {
        int index = step.ordinal();
        int previous = progress[index];
        if (previous == percent && label.equals(labels[index])) return;
        long now = SystemClock.elapsedRealtime();
        if (stepStart[index] == 0 || previous == FAILED || previous == COMPLETE && percent != COMPLETE) {
            stepStart[index] = now;
            stepEnd[index] = 0;
        }
        if (percent == FAILED || percent == COMPLETE) stepEnd[index] = now;
        progress[index] = percent;
        if (!label.equals(labels[index])) addLog(now, step.title + " · " + label);
        labels[index] = label;
        if (observer != null) observer.run();
    }

    synchronized void cancelCatalog() {
        int index = Step.CATALOG.ordinal();
        if (progress[index] != WORKING) return;
        update(Step.CATALOG, usingCachedCatalog ? "Opened saved catalog" : "Waiting",
                usingCachedCatalog ? COMPLETE : WAITING);
        if (!usingCachedCatalog) stepStart[index] = stepEnd[index] = 0;
    }

    synchronized void cachedCatalog() {
        if (!usingCachedCatalog) {
            usingCachedCatalog = true;
            addLog(SystemClock.elapsedRealtime(), "Opened saved catalog");
            if (observer != null) observer.run();
        }
    }

    synchronized Snapshot snapshot() {
        long now = SystemClock.elapsedRealtime();
        long[] elapsed = new long[stepStart.length];
        for (int i = 0; i < elapsed.length; i++) {
            elapsed[i] = stepStart[i] == 0 ? 0 : (stepEnd[i] == 0 ? now : stepEnd[i]) - stepStart[i];
        }
        return new Snapshot(labels.clone(), progress.clone(), elapsed, log.toArray(new String[0]),
                usingCachedCatalog);
    }

    private void addLog(long now, String message) {
        if (log.size() == 12) log.removeFirst();
        log.addLast(String.format(Locale.ROOT, "%5.1fs  %s", (now - started) / 1000.0, message));
    }

    static final class Snapshot {
        final String[] labels, log;
        final int[] progress;
        final long[] elapsed;
        final boolean cachedCatalog;

        Snapshot(String[] labels, int[] progress, long[] elapsed, String[] log, boolean cachedCatalog) {
            this.labels = labels;
            this.progress = progress;
            this.elapsed = elapsed;
            this.log = log;
            this.cachedCatalog = cachedCatalog;
        }
    }
}
