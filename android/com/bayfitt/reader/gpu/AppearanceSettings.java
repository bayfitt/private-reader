package com.bayfitt.reader.gpu;

import android.app.AlertDialog;
import android.app.TimePickerDialog;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.graphics.Typeface;
import android.text.InputType;
import android.text.format.DateFormat;
import android.view.Gravity;
import android.view.View;
import android.widget.*;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.time.LocalTime;
import java.util.Calendar;
import java.util.Locale;
import java.util.TreeMap;
import java.util.function.DoubleConsumer;
import java.util.function.DoubleFunction;
import java.util.function.DoubleUnaryOperator;
import java.util.function.IntConsumer;

final class AppearanceSettings {
    private static final String KEY = "appearanceProfiles";
    private static final String PRESETS = "appearanceColorPresets";
    static final String[] NAMES = {"Day", "Night", "Bedtime"};

    static final class Profile {
        boolean background = true;
        double hue, white = 1, position = 1;
        int start = 420;

        JSONObject colorJson() {
            try {
                return new JSONObject().put("background", background).put("hue", hue)
                    .put("whiteness", white).put("position", position);
            } catch (JSONException invalid) {
                throw new AssertionError(invalid);
            }
        }

        JSONObject json() {
            try {
                return colorJson().put("start", start);
            } catch (JSONException invalid) {
                throw new AssertionError(invalid);
            }
        }

        void read(JSONObject data) {
            background = data.optBoolean("background", background);
            hue = clamp(data.optDouble("hue", hue), 360);
            white = clamp(data.optDouble("whiteness", white), 1);
            position = clamp(data.optDouble("position", position), 1);
            start = Math.max(0, Math.min(1439, data.optInt("start", start)));
        }
    }

    final Profile[] profiles = {new Profile(), new Profile(), new Profile()};
    final TreeMap<String, JSONObject> presets = new TreeMap<>(String.CASE_INSENSITIVE_ORDER);
    boolean enabled, bedtime;
    int selected;

    static AppearanceSettings load(SharedPreferences p, int oldTheme, int oldKelvin) {
        AppearanceSettings settings = new AppearanceSettings();
        settings.profiles[0].background = oldTheme == 0;
        if (oldTheme == 2) settings.profiles[0].position = positionAt(oldKelvin);
        settings.profiles[1].background = false;
        settings.profiles[1].position = positionAt(2600);
        settings.profiles[1].start = 1260;
        settings.profiles[2].background = false;
        settings.profiles[2].position = 0;
        settings.profiles[2].start = 1380;
        try {
            JSONObject stored = new JSONObject(p.getString(PRESETS, "{}"));
            stored.keys().forEachRemaining(name -> {
                JSONObject color = stored.optJSONObject(name);
                if (color != null && !name.trim().isEmpty()) settings.presets.put(name, color);
            });
        } catch (JSONException invalid) {
            // Profiles can still be loaded if the separate preset store is damaged.
        }
        try {
            JSONObject data = new JSONObject(p.getString(KEY, "{}"));
            JSONArray profiles = data.optJSONArray("profiles");
            if (profiles == null || profiles.length() != 3) return settings;
            settings.selected = Math.max(0, Math.min(2, data.optInt("selected", 0)));
            for (int i = 0; i < 3; i++) settings.profiles[i].read(profiles.getJSONObject(i));
            settings.bedtime = data.optBoolean("bedtime");
            settings.enabled = data.optBoolean("enabled") && settings.valid();
        } catch (JSONException invalid) {
            settings.enabled = false;
        }
        return settings;
    }

    void save(SharedPreferences p) {
        try {
            JSONArray data = new JSONArray();
            for (Profile profile : profiles) data.put(profile.json());
            p.edit().putString(KEY, new JSONObject().put("profiles", data).put("selected", selected)
                .put("enabled", enabled).put("bedtime", bedtime).toString()).apply();
        } catch (JSONException invalid) {
            throw new AssertionError(invalid);
        }
    }

    void savePresets(SharedPreferences p) {
        p.edit().putString(PRESETS, new JSONObject(presets).toString()).apply();
    }

    int active() {
        if (!enabled) return selected;
        LocalTime time = LocalTime.now();
        int minute = time.getHour() * 60 + time.getMinute();
        int nearest = 1440, active = 0;
        for (int i = 0; i < (bedtime ? 3 : 2); i++) {
            int elapsed = (minute + 1440 - profiles[i].start) % 1440;
            if (elapsed < nearest) { nearest = elapsed; active = i; }
        }
        return active;
    }

    boolean valid() {
        for (int i = 0; i < (bedtime ? 3 : 2); i++) {
            for (int j = 0; j < i; j++) {
                if (profiles[i].start == profiles[j].start) return false;
            }
        }
        return true;
    }

    static double clamp(double value, double max) {
        return Double.isFinite(value) ? Math.min(max, Math.max(0, value)) : 0;
    }

    private static int kelvinAt(double p) {
        return (int)Math.round(1.0 / ((1.0 - p) / 800.0 + p / 6500.0));
    }

    private static double positionAt(double kelvin) {
        double k = Math.min(6500.0, Math.max(800.0, kelvin));
        return clamp((1.0 / k - 1.0 / 800.0) / (1.0 / 6500.0 - 1.0 / 800.0), 1);
    }

    static final class Editor extends LinearLayout {
        final MainActivity activity;
        final AppearanceSettings state;
        final SharedPreferences preferences;
        final Runnable changed;
        final LinearLayout form;
        final TextView active;
        final SettingsCheckRow bedtime;
        final SettingsCheckRow schedule;
        private Control[] profileControls = new Control[0];
        private final Runnable gradientRefresh = this::refreshGradients;
        Runnable finish = () -> {};

        Editor(MainActivity activity, AppearanceSettings state, SharedPreferences preferences,
                Runnable changed) {
            super(activity);
            this.activity = activity;
            this.state = state;
            this.preferences = preferences;
            this.changed = changed;
            setOrientation(VERTICAL);
            addView(label("Appearance"));
            schedule = new SettingsCheckRow(activity,"Schedule appearance",state.enabled,null);
            addView(schedule,new LayoutParams(-1,dp(56)));
            bedtime = new SettingsCheckRow(activity,"Schedule Bedtime",state.bedtime,null);
            addView(bedtime,new LayoutParams(-1,dp(56)));
            active = label("");
            addView(active);
            RadioGroup picker = radios(NAMES, state.selected, index -> {
                finish.run();
                state.selected = index;
                buildProfile();
                changed.run();
            });
            addView(picker);
            form = new LinearLayout(activity);
            form.setOrientation(VERTICAL);
            addView(form);
            schedule.setOnCheckedChangeListener((v, on) -> {
                if (on && !state.valid()) { duplicate(); schedule.setChecked(false); return; }
                state.enabled = on;
                refresh();
                changed.run();
            });
            bedtime.setOnCheckedChangeListener((v, on) -> {
                state.bedtime = on;
                if (on && state.enabled && !state.valid()) { duplicate(); bedtime.setChecked(false); return; }
                refresh();
                changed.run();
            });
            buildProfile();
            refresh();
        }

        private int dp(int n) { return Math.round(n * getResources().getDisplayMetrics().density); }

        private TextView label(String text) {
            TextView label = new TextView(activity);
            label.setText(text);
            label.setPadding(dp(4), dp(7), dp(4), dp(3));
            return label;
        }

        private RadioGroup radios(String[] labels, int selected, IntConsumer change) {
            RadioGroup group = new RadioGroup(activity);
            group.setOrientation(HORIZONTAL);
            int[] ids = new int[labels.length];
            for (int i = 0; i < labels.length; i++) {
                RadioButton item = new RadioButton(activity);
                AppPalette.configureRadio(item);
                item.setText(labels[i]);
                item.setMinHeight(dp(48));
                Typeface face = item.getTypeface();
                item.setOnCheckedChangeListener((view, checked) ->
                    item.setTypeface(face, checked ? Typeface.BOLD : Typeface.NORMAL));
                item.setId(ids[i] = View.generateViewId());
                group.addView(item, new RadioGroup.LayoutParams(0, -2, 1));
            }
            group.check(ids[selected]);
            group.setOnCheckedChangeListener((g, id) -> {
                for (int i = 0; i < ids.length; i++) if (ids[i] == id) change.accept(i);
            });
            return group;
        }

        void refresh() {
            int current = state.active();
            String editing = current == state.selected ? "" : "   ·   Editing " + NAMES[state.selected];
            active.setText("Active profile · " + NAMES[current] + editing);
            bedtime.setVisibility(state.enabled ? VISIBLE : GONE);
        }

        private void duplicate() {
            Toast.makeText(activity, "Choose different start times for enabled profiles", Toast.LENGTH_SHORT).show();
        }

        private String timeLabel(int min) {
            Calendar time = Calendar.getInstance();
            time.set(Calendar.HOUR_OF_DAY, min / 60);
            time.set(Calendar.MINUTE, min % 60);
            return DateFormat.getTimeFormat(activity).format(time.getTime());
        }

        private void buildProfile() {
            Profile profile = state.profiles[state.selected];
            form.removeAllViews();
            Button start = new Button(activity);
            start.setText("Starts at " + timeLabel(profile.start));
            start.setOnClickListener(v -> {
                TimePickerDialog dialog = new TimePickerDialog(activity, (view, hour, minute) -> {
                    int old = profile.start;
                    profile.start = hour * 60 + minute;
                    if (!state.valid()) {
                        profile.start = old;
                        duplicate();
                        return;
                    }
                    start.setText("Starts at " + timeLabel(profile.start));
                    changed.run();
                }, profile.start / 60, profile.start % 60, DateFormat.is24HourFormat(activity));
                dialog.show();
                activity.styleDialog(dialog);
            });
            form.addView(start);
            TextView target = label(targetLabel(profile));
            form.addView(target);
            form.addView(radios(new String[]{"Color text", "Color background"}, profile.background ? 1 : 0, i -> {
                profile.background = i == 1;
                target.setText(targetLabel(profile));
                changed.run();
                scheduleGradientRefresh();
            }));
            LinearLayout presets = new LinearLayout(activity);
            presets.addView(action("Save preset", () -> namePreset(profile)), new LayoutParams(0, -2, 1));
            presets.addView(action("Saved presets", this::showPresets), new LayoutParams(0, -2, 1));
            form.addView(presets);
            Control hue = control("Hue", profile.hue / 360, v -> profile.hue = v * 360,
                v -> String.format(Locale.ROOT, "%.1f", v * 360), v -> v / 360,0);
            Control white = control("Whiteness (%)", profile.white, v -> profile.white = v,
                v -> String.format(Locale.ROOT, "%.1f", v * 100), v -> v / 100,1);
            Control temp = control("Color temperature (K)", profile.position, v -> profile.position = v,
                v -> Integer.toString(kelvinAt(v)), AppearanceSettings::positionAt,2);
            profileControls = new Control[]{hue,white,temp};
            finish = () -> { hue.finish(); white.finish(); temp.finish(); };
            refreshGradients();
        }

        private String targetLabel(Profile profile) {
            return "Color target · " + (profile.background ? "Background" : "Text");
        }

        private Button action(String text, Runnable onClick) {
            Button button = new Button(activity);
            button.setText(text);
            button.setOnClickListener(view -> onClick.run());
            return button;
        }

        private void namePreset(Profile profile) {
            finish.run();
            JSONObject color = profile.colorJson();
            EditText name = new EditText(activity);
            name.setHint("Preset name");
            name.setSingleLine(true);
            name.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES);
            LinearLayout body = new LinearLayout(activity);
            body.setPadding(dp(20), 0, dp(20), 0);
            body.addView(name, new LayoutParams(-1, -2));
            AlertDialog naming = activity.dialog().setTitle("Save color preset")
                .setView(body).setNegativeButton("Cancel", null).setPositiveButton("Save", null).show();
            naming.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
                String label = name.getText().toString().trim();
                if (label.isEmpty()) {
                    name.setError("Enter a preset name");
                    return;
                }
                naming.dismiss();
                if (state.presets.containsKey(label)) {
                    activity.dialog().setTitle("Replace color preset?")
                        .setMessage(label)
                        .setNegativeButton("Cancel", null)
                        .setPositiveButton("Replace", (dialog, button) -> storePreset(label, color)).show();
                } else {
                    storePreset(label, color);
                }
            });
        }

        private void storePreset(String name, JSONObject color) {
            state.presets.put(name, color);
            state.savePresets(preferences);
            Toast.makeText(activity, "Saved " + name, Toast.LENGTH_SHORT).show();
        }

        private void showPresets() {
            finish.run();
            AlertDialog.Builder builder = activity.dialog().setTitle("Saved color presets")
                .setNegativeButton("Close", null);
            if (state.presets.isEmpty()) {
                builder.setMessage("No saved color presets.").show();
                return;
            }
            LinearLayout list = new LinearLayout(activity);
            list.setOrientation(VERTICAL);
            ScrollView scroll = new ScrollView(activity);
            scroll.addView(list);
            AlertDialog chooser = builder.setView(scroll).show();
            state.presets.forEach((name, color) -> {
                LinearLayout row = new LinearLayout(activity);
                row.setGravity(Gravity.CENTER_VERTICAL);
                Button use = action(name, () -> {
                    chooser.dismiss();
                    state.profiles[state.selected].read(color);
                    buildProfile();
                    changed.run();
                });
                use.setAllCaps(false);
                row.addView(use, new LayoutParams(0, -2, 1));
                Button delete = action("Delete", () -> {
                    chooser.dismiss();
                    activity.dialog().setTitle("Delete color preset?")
                        .setMessage(name)
                        .setNegativeButton("Cancel", null)
                        .setPositiveButton("Delete", (dialog, button) -> {
                            state.presets.remove(name);
                            state.savePresets(preferences);
                            showPresets();
                        }).show();
                });
                delete.setContentDescription("Delete " + name);
                row.addView(delete, new LayoutParams(-2, -2));
                list.addView(row);
            });
            activity.currentPalette().apply(list);
        }

        private Control control(String name, double initial, DoubleConsumer update,
                                DoubleFunction<String> format, DoubleUnaryOperator parse,int gradientAxis) {
            Control control = new Control(name, initial, update, format, parse,gradientAxis);
            form.addView(control);
            return control;
        }

        private void scheduleGradientRefresh() {
            removeCallbacks(gradientRefresh);
            postDelayed(gradientRefresh,120);
        }

        private void refreshGradients() {
            if(profileControls.length!=3)return;
            Profile profile=state.profiles[state.selected];
            for(Control control:profileControls) {
                int[] colors=gradientColors(profile,control.gradientAxis);
                AppPalette.gradientTrack(control.slider,colors);
            }
        }

        private int[] gradientColors(Profile profile,int axis) {
            int[] colors=new int[9];
            try {
                for(int i=0;i<colors.length;i++) {
                    double value=i/(double)(colors.length-1);
                    Profile sample=new Profile();
                    sample.background=profile.background;
                    sample.hue=profile.hue;
                    sample.white=profile.white;
                    sample.position=profile.position;
                    if(axis==0)sample.hue=value*360;
                    else if(axis==1)sample.white=value;
                    else sample.position=value;
                    JSONObject palette=new JSONObject(MainActivity.nativePalette(sample.json().toString()));
                    JSONArray rgb=palette.optJSONArray(sample.background?"paper":"ink");
                    colors[i]=Color.rgb((int)Math.round(255*rgb.optDouble(0)),
                        (int)Math.round(255*rgb.optDouble(1)),(int)Math.round(255*rgb.optDouble(2)));
                }
                return colors;
            } catch(Exception|LinkageError unavailable) {
                for(int i=0;i<colors.length;i++) {
                    float value=i/(float)(colors.length-1);
                    if(axis==0)colors[i]=Color.HSVToColor(new float[]{value*360,1,1});
                    else if(axis==1)colors[i]=Color.HSVToColor(new float[]{(float)profile.hue,1-value,1});
                    else {
                        float[] tint=ReaderSettings.temperature(kelvinAt(value));
                        colors[i]=Color.rgb((int)(255*tint[0]),(int)(255*tint[1]),(int)(255*tint[2]));
                    }
                }
                return colors;
            }
        }

        private final class Control extends LinearLayout {
            final SeekBar slider;
            final EditText number;
            final DoubleConsumer update;
            final DoubleFunction<String> format;
            final DoubleUnaryOperator parse;
            final int gradientAxis;
            double position;

            Control(String name, double initial, DoubleConsumer update,
                    DoubleFunction<String> format, DoubleUnaryOperator parse,int gradientAxis) {
                super(activity);
                setOrientation(VERTICAL);
                this.update = update;
                this.format = format;
                this.parse = parse;
                this.gradientAxis=gradientAxis;
                LinearLayout header = new LinearLayout(activity);
                header.setBaselineAligned(false);
                header.setGravity(Gravity.CENTER_VERTICAL);
                header.addView(label(name), new LayoutParams(0, -2, 1));
                Button down = increment("−", "Decrease " + name, -0.001);
                header.addView(down, new LayoutParams(dp(48), -2));
                number = new EditText(activity);
                number.setSingleLine(true);
                number.setTextSize(16);
                number.setContentDescription(name);
                number.setInputType(InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_FLAG_SIGNED
                    | InputType.TYPE_NUMBER_FLAG_DECIMAL);
                header.addView(number, new LayoutParams(dp(68), -2));
                header.addView(increment("+", "Increase " + name, 0.001), new LayoutParams(dp(48), -2));
                addView(header, new LayoutParams(-1, -2));
                slider = AppPalette.slider(activity);
                slider.setMax(10000);
                slider.setMinimumHeight(dp(40));
                slider.setContentDescription(name);
                addView(slider, new LayoutParams(-1, -2));
                render(initial);
                slider.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
                    public void onProgressChanged(SeekBar view, int value, boolean user) {
                        if (user) apply(value / 10000.0);
                    }
                    public void onStartTrackingTouch(SeekBar view) {}
                    public void onStopTrackingTouch(SeekBar view) { scheduleGradientRefresh(); }
                });
                number.setOnFocusChangeListener((view, focus) -> { if (!focus) finish(); });
                number.setOnEditorActionListener((view, action, event) -> { finish(); return false; });
            }

            Button increment(String text, String description, double amount) {
                Button button = new Button(activity);
                button.setMinWidth(0);
                button.setMinimumWidth(0);
                button.setPadding(0, 0, 0, 0);
                button.setText(text);
                button.setContentDescription(description);
                button.setOnClickListener(view -> apply(position + amount));
                return button;
            }

            void render(double value) {
                position = clamp(value, 1);
                slider.setProgress((int)Math.round(position * 10000));
                number.setText(format.apply(position));
            }

            void apply(double value) {
                render(value);
                update.accept(position);
                changed.run();
                scheduleGradientRefresh();
            }

            void finish() {
                String entered = number.getText().toString().trim();
                if (entered.equals(format.apply(position))) return;
                try {
                    double value = Double.parseDouble(entered);
                    if (Double.isFinite(value)) { apply(parse.applyAsDouble(value)); return; }
                } catch (NumberFormatException invalid) {
                    // Restore the most recent valid value.
                }
                render(position);
            }
        }
    }
}
