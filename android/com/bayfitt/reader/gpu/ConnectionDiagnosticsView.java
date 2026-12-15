package com.bayfitt.reader.gpu;

import android.content.Context;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.util.Locale;

final class ConnectionDiagnosticsView extends LinearLayout {
    private final ReaderConnectionStatus.Step[] steps;
    private final TextView heading, log;
    private final TextView[] labels;
    private final ProgressBar[] bars;
    private final Button copyLog;
    private final GradientDrawable logBackground = new GradientDrawable();
    private final boolean compact;
    private String text = "";

    ConnectionDiagnosticsView(Context context, boolean compact, Runnable copyAction) {
        super(context);
        this.compact = compact;
        steps = ReaderConnectionStatus.Step.values();
        setOrientation(VERTICAL);
        setPadding(dp(12), dp(6), dp(12), dp(8));
        heading = label(17);
        heading.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        labels = new TextView[steps.length];
        bars = new ProgressBar[steps.length];
        for (int i = 0; i < steps.length; i++) {
            labels[i] = label(13);
            labels[i].setPadding(0, dp(3), 0, 0);
            ProgressBar bar = new ProgressBar(context, null, android.R.attr.progressBarStyleHorizontal);
            bar.setMax(100);
            bar.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            bars[i] = bar;
            addView(bar, new LayoutParams(-1, dp(6)));
        }
        log = label(compact ? 11 : 12);
        log.setTextColor(Color.WHITE);
        log.setTypeface(Typeface.MONOSPACE);
        log.setTextIsSelectable(!compact);
        log.setPadding(dp(8), dp(5), dp(8), dp(5));
        logBackground.setCornerRadius(dp(4));
        log.setBackground(logBackground);
        LayoutParams logLayout = (LayoutParams) log.getLayoutParams();
        logLayout.topMargin = dp(6);
        log.setLayoutParams(logLayout);
        copyLog = new Button(context);
        copyLog.setText("Copy app log");
        copyLog.setAllCaps(false);
        copyLog.setMinHeight(dp(48));
        copyLog.setMinimumHeight(dp(48));
        copyLog.setContentDescription("Copy full app debug log");
        copyLog.setOnClickListener(view -> copyAction.run());
        addView(copyLog, new LayoutParams(-1, -2));
        copyLog.setVisibility(GONE);
        if (compact) heading.setAccessibilityLiveRegion(ACCESSIBILITY_LIVE_REGION_POLITE);
    }

    void update(ReaderConnectionStatus.Snapshot state, AppPalette palette, boolean standardServer) {
        if (logBackground.getColor() == null || logBackground.getColor().getDefaultColor() != palette.panel)
            logBackground.setColor(palette.panel);
        if (!standardServer) {
            setLabel(heading, "Custom server connection");
            for (int i = 0; i < steps.length; i++) {
                labels[i].setVisibility(GONE);
                bars[i].setVisibility(GONE);
            }
            log.setVisibility(GONE);
            copyLog.setVisibility(GONE);
            return;
        }
        int completed = 0;
        for (int step : state.progress) if (step == ReaderConnectionStatus.COMPLETE) completed++;
        String title = compact ? (state.cachedCatalog ? "Using saved catalog" : "Connecting to library")
                : "Private connection";
        setLabel(heading, title + " · " + completed + "/" + steps.length + " steps · "
                + ProgressUnits.percent(completed, steps.length) + "%");
        for (int i = 0; i < steps.length; i++) {
            ReaderConnectionStatus.Step step = steps[i];
            int index = step.ordinal(), progress = state.progress[index];
            long elapsed = state.elapsed[index];
            String label = step.title + " · " + state.labels[index];
            if (progress == ReaderConnectionStatus.COMPLETE) label += " · 100%";
            if (elapsed >= 100) label += String.format(Locale.ROOT, " · %.1f s", elapsed / 1000.0);
            setLabel(labels[i], label);
            labels[i].setVisibility(VISIBLE);
            bars[i].setVisibility(VISIBLE);
            bars[i].setProgress(Math.max(0, progress));
        }
        StringBuilder buffer = new StringBuilder();
        int first = compact ? Math.max(state.log.length - 3, 0) : 0;
        for (int i = first; i < state.log.length; i++) {
            if (buffer.length() != 0) buffer.append('\n');
            buffer.append(state.log[i]);
        }
        String next = buffer.toString();
        if (!next.equals(text)) {
            text = next;
            log.setText(text);
        }
        log.setVisibility(compact && !text.isEmpty() ? VISIBLE : GONE);
        boolean failed = false;
        for (int progress : state.progress) failed |= progress == ReaderConnectionStatus.FAILED;
        copyLog.setVisibility(compact && failed ? VISIBLE : GONE);
    }

    private static void setLabel(TextView view, String next) {
        if (!next.contentEquals(view.getText())) view.setText(next);
    }

    private TextView label(int size) {
        TextView view = new TextView(getContext());
        view.setTextSize(size);
        addView(view, new LayoutParams(-1, -2));
        return view;
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }
}
