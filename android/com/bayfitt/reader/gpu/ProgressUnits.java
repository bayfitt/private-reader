package com.bayfitt.reader.gpu;

import java.util.Locale;

/** Decimal network units. A ratio always refers to the named, measured unit. */
final class ProgressUnits {
    private ProgressUnits() {}

    static int percent(long done, long total) {
        if (done <= 0 || total <= 0) return 0;
        if (done >= total) return 100;
        return Math.min(99, (int)(100.0 * done / total));
    }

    static String bytes(long n) {
        if (n < 1000) return Math.max(0, n) + " B";
        if (n < 1_000_000) return String.format(Locale.ROOT, "%.1f kB", n / 1000.0);
        if (n < 1_000_000_000L) return String.format(Locale.ROOT, "%.2f MB", n / 1_000_000.0);
        return String.format(Locale.ROOT, "%.2f GB", n / 1_000_000_000.0);
    }

    static String count(String unit, long done, long total, long bodyBytes) {
        String numbers = unit + " " + done + (total > 0 ? " / " + total : "");
        return numbers + " · " + bytes(bodyBytes);
    }

    static String elapsed(long nanos) {
        long seconds = nanos / 1_000_000_000L;
        return seconds < 1 ? "" : " · " + seconds + " s";
    }

    static String transfer(long received, long total) {
        // For close values do not round two different byte counts to the same number.
        String done = bytes(received);
        String size = bytes(total);
        if (received != total && done.equals(size)) return received + " / " + total + " B";
        return done + " / " + size;
    }
}
