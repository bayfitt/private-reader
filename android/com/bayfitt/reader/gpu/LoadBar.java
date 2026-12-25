package com.bayfitt.reader.gpu;

import android.content.Context;
import android.graphics.Typeface;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

/** Only changes when the work or measured count changes. No animation timer. */
final class LoadBar extends LinearLayout {
    private final TextView stage, number, detail;
    private final ProgressBar bar;

    LoadBar(Context context) {
        super(context);
        setOrientation(VERTICAL);
        int gap = Math.round(8 * getResources().getDisplayMetrics().density);
        setPadding(gap * 2, gap, gap * 2, gap);
        LinearLayout line = new LinearLayout(context);
        line.setGravity(Gravity.CENTER_VERTICAL);
        stage = new TextView(context);
        stage.setTextSize(15);
        stage.setAccessibilityLiveRegion(ACCESSIBILITY_LIVE_REGION_POLITE);
        line.addView(stage, new LayoutParams(0, -2, 1));
        number = new TextView(context);
        number.setTextSize(15);
        number.setTypeface(Typeface.DEFAULT_BOLD);
        number.setPadding(gap, 0, 0, 0);
        line.addView(number);
        addView(line, new LayoutParams(-1, -2));
        bar = new ProgressBar(context, null, android.R.attr.progressBarStyleHorizontal);
        bar.setMax(100);
        bar.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        addView(bar, new LayoutParams(-1, gap * 2));
        detail = new TextView(context);
        detail.setTextSize(13);
        addView(detail, new LayoutParams(-1, -2));
    }

    private static void label(TextView v, String text) {
        if (!text.contentEquals(v.getText())) v.setText(text);
    }

    void update(String title, RequestScope.Ticket ticket, WireReaderAccess reader) {
        RequestScope.Progress part = ticket.progress;
        long wire = reader.bodyProgress(ticket);
        long received = wire & 0xffff_ffffL, length = wire >>> 32;
        String elapsed = ProgressUnits.elapsed(System.nanoTime() - ticket.startedNanos);
        int percent = part.percent(received, length);
        boolean fullyPreloaded = part.total > 0 && part.done >= part.total && part.network == 0;
        bar.setVisibility(fullyPreloaded ? View.GONE : View.VISIBLE);
        if (part.expected > 0) {
            String detail = ProgressUnits.transfer(part.bytes + received, part.expected) + elapsed;
            if (part.total > 0) detail += " · " + part.unit + " " + part.done + " / " + part.total;
            if (part.network >= 0 && part.bytes > part.network)
                detail += "\nCached " + ProgressUnits.bytes(part.bytes - part.network)
                        + " · Network " + ProgressUnits.bytes(part.network + received);
            show(title, percent, detail);
        } else if (length > 0 && part.total <= 1) {
            show(title, percent, ProgressUnits.transfer(received, length) + elapsed);
        } else {
            show(title, percent,
                    ProgressUnits.count(part.unit, part.done, part.total, part.bytes + received) + elapsed);
        }
    }

    void show(String title, int percent, String measured) {
        label(stage, title);
        label(number, percent + "%");
        label(detail, measured);
        if (bar.getProgress() != percent) bar.setProgress(percent);
    }
}
