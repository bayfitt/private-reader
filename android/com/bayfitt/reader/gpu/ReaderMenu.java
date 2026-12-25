package com.bayfitt.reader.gpu;

import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.graphics.Typeface;
import android.os.Build;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.Spinner;
import android.widget.TextView;

import java.util.EnumMap;
import java.util.IdentityHashMap;
import java.util.Map;
import java.util.WeakHashMap;

/** The reader's menu stack. The menu scale is independent of document text size. */
final class ReaderMenu extends LinearLayout {
    enum Section {
        HOME("Reader menu", ""),
        READING("Reading", "🍎"),
        TEXT_SETTINGS("Text settings", "🍓"),
        APPEARANCE("Appearance", "🍊"),
        NETWORK("Network", "🍇"),
        PRINT("Print", "🍋"),
        STORAGE("Storage", "🍒"),
        UPDATES("App updates", "🍑");

        final String title;
        final String fruit;

        Section(String title, String fruit) {
            this.title = title;
            this.fruit = fruit;
        }
    }

    private static final int MIN_SIZE = 85;
    private static final int STEP = 5;
    private static final int STEPS = 8;
    private static final int DEFAULT_SIZE = 100;
    private static final String PREF_SIZE = "menuSizePercent";

    private final EnumMap<Section, LinearLayout> panels = new EnumMap<>(Section.class);
    private final WeakHashMap<View, ControlSize> sizes = new WeakHashMap<>();
    private final IdentityHashMap<View, Float> hiddenForPreview = new IdentityHashMap<>();
    private final ScrollView scroll;
    private final TextView title;
    private final Button back;
    private Section current = Section.HOME;
    private int size;

    ReaderMenu(Context context, SharedPreferences prefs, Runnable goBack, Runnable close) {
        super(context);
        size = MIN_SIZE + STEP * Math.max(0, Math.min(STEPS,
                Math.round((prefs.getInt(PREF_SIZE, DEFAULT_SIZE) - MIN_SIZE) / (float) STEP)));
        setOrientation(VERTICAL);
        setFocusableInTouchMode(true);
        setPadding(dp(this, 12), dp(this, 4), dp(this, 12), dp(this, 2));

        LinearLayout header = new LinearLayout(context);
        header.setGravity(Gravity.CENTER_VERTICAL);
        back = action("‹ Back", goBack);
        back.setContentDescription("Back");
        header.addView(back, new LayoutParams(-2, -2));
        title = new TextView(context);
        title.setTextSize(18);
        title.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        title.setPaddingRelative(dp(this, 8), 0, dp(this, 8), 0);
        if (Build.VERSION.SDK_INT >= 28) title.setAccessibilityHeading(true);
        header.addView(title, new LayoutParams(0, -2, 1));
        header.addView(action("Close", close), new LayoutParams(-2, -2));
        scroll = new ScrollView(context);
        scroll.setFillViewport(true);
        scroll.setScrollbarFadingEnabled(false);
        scroll.setScrollBarSize(dp(this, 4));
        LinearLayout contents = new LinearLayout(context);
        contents.setOrientation(VERTICAL);
        contents.addView(header, new LayoutParams(-1, -2));
        for (Section section : Section.values()) {
            LinearLayout panel = new LinearLayout(context);
            panel.setOrientation(VERTICAL);
            panel.setPadding(0, dp(this, 5), dp(this, 5), dp(this, 12));
            panels.put(section, panel);
            contents.addView(panel, new LayoutParams(-1, -2));
        }
        scroll.addView(contents, new ScrollView.LayoutParams(-1, -2));
        addView(scroll, new LayoutParams(-1, 0, 1));
        show(Section.HOME);
    }

    LinearLayout panel(Section section) { return panels.get(section); }

    Section current() { return current; }

    void show(Section next) {
        current = next;
        for (Section section : Section.values())
            panel(section).setVisibility(section == next ? VISIBLE : GONE);
        back.setVisibility(next == Section.HOME ? GONE : VISIBLE);
        title.setText(next.title);
        scroll.scrollTo(0, 0);
        scroll.post(() -> {
            if (current == next) scroll.scrollTo(0, 0);
        });
    }

    void isolateSlider(SeekBar slider) {
        for (View child=slider; child!=this && child.getParent() instanceof ViewGroup;) {
            ViewGroup parent=(ViewGroup)child.getParent();
            for(int i=0;i<parent.getChildCount();i++){
                View sibling=parent.getChildAt(i);
                if(sibling==child||sibling.getVisibility()!=VISIBLE)continue;
                hiddenForPreview.put(sibling,sibling.getAlpha());
                sibling.setAlpha(0f);
            }
            child=parent;
        }
        setBackgroundColor(Color.TRANSPARENT);
        scroll.setVerticalScrollBarEnabled(false);
    }

    void restoreAfterPreview(int background) {
        for(Map.Entry<View,Float> entry:hiddenForPreview.entrySet())
            entry.getKey().setAlpha(entry.getValue());
        hiddenForPreview.clear();
        scroll.setVerticalScrollBarEnabled(true);
        setBackgroundColor(background);
    }

    void reveal(View view) {
        view.post(() -> view.requestRectangleOnScreen(
                new android.graphics.Rect(0, 0, view.getWidth(), view.getHeight()), false));
    }

    void link(Section from, Section to, Runnable open) {
        link(from, to.fruit, to.title, open);
    }

    void link(Section from, String fruit, String label, Runnable open) {
        Button target = action(fruit + "   " + label, open);
        target.setTextSize(18);
        target.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        target.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
        target.setContentDescription(label);
        LayoutParams layout = new LayoutParams(-1, -2);
        layout.bottomMargin = dp(this, 6);
        panel(from).addView(target, layout);
    }

    void addSizeControl(SharedPreferences prefs, Runnable restyle) {
        LinearLayout home = panel(Section.HOME);
        TextView label = status(home, "Menu size", size + "%");
        SeekBar slider = AppPalette.slider(getContext());
        slider.setContentDescription("Menu size");
        slider.setMinHeight(dp(this, 48));
        slider.setMax(STEPS);
        slider.setProgress((size - MIN_SIZE) / STEP);
        home.addView(slider, new LayoutParams(-1, -2));
        slider.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onStartTrackingTouch(SeekBar control) {}
            @Override public void onStopTrackingTouch(SeekBar control) {}
            @Override public void onProgressChanged(SeekBar control, int progress, boolean user) {
                if (!user) return;
                size = MIN_SIZE + STEP * progress;
                label.setText(size + "%");
                prefs.edit().putInt(PREF_SIZE, size).apply();
                restyle.run();
            }
        });
    }

    private Button action(String label, Runnable invoke) {
        Button action = new Button(getContext());
        action.setText(label);
        action.setAllCaps(false);
        action.setOnClickListener(view -> invoke.run());
        return action;
    }

    static TextView heading(LinearLayout panel, String title) {
        TextView label = new TextView(panel.getContext());
        label.setText(title);
        label.setTextSize(16);
        label.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        label.setPadding(0, dp(panel, 8), 0, dp(panel, 2));
        if (Build.VERSION.SDK_INT >= 28) label.setAccessibilityHeading(true);
        panel.addView(label, new LayoutParams(-1, -2));
        return label;
    }

    static TextView status(LinearLayout panel, String title, String text) {
        TextView label = heading(panel, title);
        TextView value = new StatusValue(panel.getContext());
        value.setId(View.generateViewId());
        label.setLabelFor(value.getId());
        value.setText(text);
        value.setTextSize(15);
        value.setPaddingRelative(dp(panel, 14), 0, 0, dp(panel, 6));
        panel.addView(value, new LayoutParams(-1, -2));
        return value;
    }

    static final class StatusValue extends TextView {
        StatusValue(Context context) { super(context); }
    }

    void scaleControl(View view) {
        if (!(view instanceof TextView) && !(view instanceof Spinner) && !(view instanceof SeekBar))
            return;
        ControlSize scaled = sizes.get(view);
        if (scaled == null) {
            float textSize = view instanceof TextView ? ((TextView) view).getTextSize() : 0;
            if (view instanceof Button) {
                textSize = Math.max(textSize, TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP,
                        16, getResources().getDisplayMetrics()));
                ((Button) view).setAllCaps(false);
            }
            scaled = new ControlSize(textSize, view.getPaddingStart(), view.getPaddingEnd(),
                    view.getLayoutParams() == null ? -2 : view.getLayoutParams().height);
            sizes.put(view, scaled);
        }
        if (scaled.applied == size) return;
        scaled.applied = size;
        float factor = size / 100f;
        if (view instanceof TextView)
            ((TextView) view).setTextSize(TypedValue.COMPLEX_UNIT_PX, scaled.text * factor);
        boolean action = view instanceof Button || view instanceof Spinner;
        if (!action && !(view instanceof SeekBar)) return;
        view.setMinimumHeight(dp(this, Math.max(48, Math.round(52 * factor))));
        int horizontal = dp(this, Math.round(10 * factor));
        if (action)
            view.setPaddingRelative(Math.max(scaled.start, horizontal), dp(this, 5),
                    Math.max(scaled.end, horizontal), dp(this, 5));
        if (view instanceof TextView)
            ((TextView) view).setMinHeight(view.getMinimumHeight());
        ViewGroup.LayoutParams layout = view.getLayoutParams();
        if (layout != null && scaled.height > 0 && view instanceof Button) {
            layout.height = ViewGroup.LayoutParams.WRAP_CONTENT;
            view.setLayoutParams(layout);
        }
    }

    private static int dp(View view, int value) {
        return Math.round(view.getResources().getDisplayMetrics().density * value);
    }

    private static final class ControlSize {
        final float text;
        final int start, end, height;
        int applied;
        ControlSize(float text, int start, int end, int height) {
            this.text = text;
            this.start = start;
            this.end = end;
            this.height = height;
        }
    }
}
