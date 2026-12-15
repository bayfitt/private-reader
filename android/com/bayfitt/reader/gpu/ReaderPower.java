package com.bayfitt.reader.gpu;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.BatteryManager;
import android.os.Build;
import android.os.PowerManager;
import android.os.SystemClock;
import android.view.WindowManager;
import java.util.Locale;

/** Foreground transitions and explicit snapshots only. No polling or wake locks. */
final class ReaderPower {
    private long started, cpuStart, sampleAt, sampleCpu;
    private int foregroundCount;
    private String startThermal = "unknown", startBattery = "unknown";
    private long updates, overlayUpdates, startUpdates, startOverlays;

    void start(Activity activity) {
        started = sampleAt = SystemClock.uptimeMillis();
        cpuStart = sampleCpu = android.os.Process.getElapsedCpuTime();
        startUpdates = updates;
        startOverlays = overlayUpdates;
        foregroundCount++;
        startThermal = thermal(activity);
        startBattery = battery(activity);
    }

    void statusRead() { updates++; }
    void overlayInvalidated() { overlayUpdates++; }

    private static String thermal(Context context) {
        if (Build.VERSION.SDK_INT < 29) return "unavailable";
        try {
            PowerManager pm = context.getSystemService(PowerManager.class);
            if (pm == null) return "unavailable";
            switch (pm.getCurrentThermalStatus()) {
                case PowerManager.THERMAL_STATUS_NONE: return "none";
                case PowerManager.THERMAL_STATUS_LIGHT: return "light";
                case PowerManager.THERMAL_STATUS_MODERATE: return "moderate";
                case PowerManager.THERMAL_STATUS_SEVERE: return "severe";
                case PowerManager.THERMAL_STATUS_CRITICAL: return "critical";
                case PowerManager.THERMAL_STATUS_EMERGENCY: return "emergency";
                case PowerManager.THERMAL_STATUS_SHUTDOWN: return "shutdown";
                default: return "unknown";
            }
        } catch (RuntimeException ignored) { return "unavailable"; }
    }

    private static String battery(Context context) {
        try {
            Intent info = context.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
            if (info == null) return "unavailable";
            int t = info.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, Integer.MIN_VALUE);
            int plugged = info.getIntExtra(BatteryManager.EXTRA_PLUGGED, -1);
            int level = info.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
            int scale = info.getIntExtra(BatteryManager.EXTRA_SCALE, -1);
            String percent = level >= 0 && level <= scale && scale > 0
                    ? Math.round(100.0 * level / scale) + "% · " : "";
            return percent + (t == Integer.MIN_VALUE ? "temperature unavailable"
                    : String.format(Locale.ROOT, "%.1f °C", t / 10.0))
                    + (plugged < 0 ? "" : plugged == 0 ? " · unplugged" : " · plugged in");
        } catch (RuntimeException ignored) { return "unavailable"; }
    }

    private static String cpu(long elapsed, long used) {
        String value = used + " ms / " + elapsed + " ms awake";
        return elapsed < 500 ? value : value + String.format(Locale.ROOT,
                " · %.1f%% of one core", 100.0 * used / elapsed);
    }

    String report(Activity activity) {
        long now = SystemClock.uptimeMillis();
        long currentCpu = android.os.Process.getElapsedCpuTime();
        boolean kept = (activity.getWindow().getAttributes().flags
                & WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) != 0;
        String out = "Power and activity\n"
                + "  Android thermal status · on open=" + startThermal + " · now=" + thermal(activity) + "\n"
                + "  Battery on open=" + startBattery + "\n  Battery now=" + battery(activity) + "\n"
                + "  Keep screen on=" + kept + " · foreground visits=" + foregroundCount + "\n"
                + "  App CPU since foreground=" + cpu(now - started, currentCpu - cpuStart) + "\n"
                + "  App CPU since previous sample=" + cpu(now - sampleAt, currentCpu - sampleCpu) + "\n"
                + "  Foreground reader status updates=" + (updates - startUpdates)
                + " · status-driven overlay redraws=" + (overlayUpdates - startOverlays) + "\n";
        if (now - sampleAt >= 500) {
            sampleAt = now;
            sampleCpu = currentCpu;
        }
        return out;
    }
}
