package android.os;

/** Monotonic host clock for the command-line tests. Excluded from the APK. */
public final class SystemClock {
    private SystemClock() {}

    public static long elapsedRealtime() {
        return System.nanoTime() / 1_000_000L;
    }

    public static long uptimeMillis() {
        return elapsedRealtime();
    }
}
