package com.bayfitt.reader.gpu;

import java.io.IOException;
import java.util.Iterator;
import org.json.JSONArray;
import org.json.JSONObject;

/** Shared guard for saved print presets and every render/print entry point. */
final class PrintSettingsValidation {
    private static final int PAPER_COUNT = 9;

    private PrintSettingsValidation() {}

    static void validate(JSONObject settings) throws Exception {
        double width = number(settings, "width", 612);
        double height = number(settings, "height", 792);
        double size = number(settings, "size", 18);
        if (!Double.isFinite(width) || !Double.isFinite(height) || !Double.isFinite(size)
                || width < 144 || width > 2000 || height < 144 || height > 2000
                || size < 8 || size > 48) {
            throw new IOException("Paper must be 144–2000 pt; text size must be 8–48 pt");
        }

        int paper = settings.has("paper") ? integer(settings, "paper", 0) : 0;
        if (paper < 0 || paper >= PAPER_COUNT) {
            throw new IOException("Choose a supported paper preset");
        }

        JSONArray columns = settings.optJSONArray("columns");
        if (settings.has("columns") && columns == null) {
            throw new IOException("Invalid print columns");
        }
        if (columns != null) {
            if (columns.length() != 3 || !(columns.optBoolean(0) || columns.optBoolean(1)
                    || columns.optBoolean(2))) {
                throw new IOException("Enable at least one print column");
            }
            for (int index = 0; index < columns.length(); index++) {
                if (!(columns.opt(index) instanceof Boolean)) {
                    throw new IOException("Invalid print columns");
                }
            }
        }

        double top = number(settings, "top", 36);
        double bottom = number(settings, "bottom", 36);
        double inside = number(settings, "inside", 24);
        double outside = number(settings, "outside", 24);
        double gutter = number(settings, "gutter", 0);
        for (double margin : new double[]{top, bottom, inside, outside, gutter}) {
            if (!Double.isFinite(margin) || margin < 0) {
                throw new IOException("Margins must be finite values of 0 pt or more");
            }
        }

        bool(settings, "serif", false);
        bool(settings, "right_bound", false);
        boolean landscape = bool(settings, "landscape", false);
        double pageWidth = landscape ? Math.max(width, height) : Math.min(width, height);
        double pageHeight = landscape ? Math.min(width, height) : Math.max(width, height);
        if (pageWidth - inside - outside - gutter < 100 || pageHeight - top - bottom < 100) {
            throw new IOException("Margins leave too little printable space");
        }

        JSONObject overrides = settings.optJSONObject("overrides");
        if (settings.has("overrides") && overrides == null) {
            throw new IOException("Invalid page text overrides");
        }
        if (overrides != null) {
            Iterator<String> pages = overrides.keys();
            while (pages.hasNext()) {
                String key = pages.next();
                int page;
                double override;
                try {
                    page = Integer.parseInt(key);
                    Object raw = overrides.opt(key);
                    if (!(raw instanceof Number)) throw new IOException("Invalid page text override");
                    override = ((Number) raw).doubleValue();
                } catch (Exception invalid) {
                    throw new IOException("Invalid page text override");
                }
                if (page < 1 || !Double.isFinite(override) || override < 8 || override > 48) {
                    throw new IOException("Override page must be positive; size 8–48 pt");
                }
            }
        }
    }

    private static double number(JSONObject settings, String key, double fallback) throws Exception {
        if (!settings.has(key)) return fallback;
        Object raw = settings.opt(key);
        if (!(raw instanceof Number)) throw new IOException("Invalid print setting: " + key);
        return ((Number) raw).doubleValue();
    }

    private static int integer(JSONObject settings, String key, int fallback) throws Exception {
        if (!settings.has(key)) return fallback;
        Object raw = settings.opt(key);
        if (!(raw instanceof Number)) throw new IOException("Invalid print setting: " + key);
        double value = ((Number) raw).doubleValue();
        if (!Double.isFinite(value) || value != Math.rint(value)
                || value < Integer.MIN_VALUE || value > Integer.MAX_VALUE) {
            throw new IOException("Invalid print setting: " + key);
        }
        return (int) value;
    }

    private static boolean bool(JSONObject settings, String key, boolean fallback) throws Exception {
        if (!settings.has(key)) return fallback;
        Object value = settings.opt(key);
        if (!(value instanceof Boolean)) throw new IOException("Invalid print setting: " + key);
        return (Boolean) value;
    }
}
