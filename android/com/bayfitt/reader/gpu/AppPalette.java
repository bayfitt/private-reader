package com.bayfitt.reader.gpu;

import android.app.Dialog;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ColorFilter;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.drawable.ClipDrawable;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.LayerDrawable;
import android.graphics.drawable.RippleDrawable;
import android.os.Build;
import android.util.StateSet;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.widget.Button;
import android.widget.CompoundButton;
import android.widget.EditText;
import android.widget.ListView;
import android.widget.ProgressBar;
import android.widget.RadioButton;
import android.widget.SeekBar;
import android.widget.Spinner;
import android.widget.Switch;
import android.widget.TextView;
import java.util.WeakHashMap;
import org.json.JSONArray;
import org.json.JSONObject;
import org.json.JSONException;

final class AppPalette {
    final boolean light;
    final int background, panel, ink, quiet, track, marker, chapterMarker, menuActionInk;
    private final int controlInk, sliderTrack, menuPanel, menuStatus;
    private final WeakHashMap<View,Boolean> styled = new WeakHashMap<>();
    private static final WeakHashMap<SeekBar,GradientDrawable> gradientTracks = new WeakHashMap<>();

    final JSONObject nativeColors;

    AppPalette(AppearanceSettings.Profile profile) {
        try {
            nativeColors = new JSONObject(MainActivity.nativePalette(profile.json().toString()));
        } catch (JSONException invalid) {
            throw new IllegalStateException("Invalid reader palette", invalid);
        }
        light = nativeColors.optBoolean("light");
        background = rgb(nativeColors.optJSONArray("paper"));
        ink = rgb(nativeColors.optJSONArray("ink"));
        marker = rgb(nativeColors.optJSONArray("accent"));
        JSONArray chapter = nativeColors.optJSONArray("chapter");
        chapterMarker = chapter == null ? marker : rgb(chapter);
        panel = mix(background, ink, light ? 0.08f : 0.16f);
        quiet = mix(background, ink, 0.72f);
        track = mix(background, ink, 0.36f);
        controlInk = minimumContrast(ink, background, light ? Color.BLACK : Color.WHITE, 4.5f);
        sliderTrack = minimumContrast(mix(background, controlInk, 0.55f), background, controlInk, 3.2f);
        int surfaceAccent = mix(ink, Color.rgb(255 - Color.red(marker),
                255 - Color.green(marker), 255 - Color.blue(marker)), 0.20f);
        int raised = mix(background, surfaceAccent, light ? 0.08f : 0.12f);
        menuPanel = minimumContrast(raised, light ? Color.BLACK : Color.WHITE,
                light ? Color.WHITE : Color.BLACK, 4.7f);
        menuStatus = minimumContrast(mix(quiet, marker, 0.52f), background,
                light ? Color.BLACK : Color.WHITE, 4.5f);
        JSONArray actions = nativeColors.optJSONArray("menu_button");
        menuActionInk = minimumContrast(actions == null ? 0xffffcc24 : rgb(actions), menuPanel,
                light ? Color.BLACK : Color.WHITE, 4.6f);
    }

    private static int rgb(JSONArray rgb) {
        return Color.rgb((int)Math.round(255*rgb.optDouble(0)),
            (int)Math.round(255*rgb.optDouble(1)), (int)Math.round(255*rgb.optDouble(2)));
    }

    private static int mix(int from, int to, float amount) {
        return Color.rgb(blend(Color.red(from), Color.red(to), amount),
                blend(Color.green(from), Color.green(to), amount),
                blend(Color.blue(from), Color.blue(to), amount));
    }

    private static int blend(int a, int b, float amount) {
        return Math.round(a + (b - a) * amount);
    }

    private static float contrast(int foreground, int background) {
        float a = Color.luminance(foreground) + 0.05f;
        float b = Color.luminance(background) + 0.05f;
        return Math.max(a,b) / Math.min(a,b);
    }

    private static int minimumContrast(int color, int paper, int endpoint, float ratio) {
        if (contrast(color, paper) >= ratio) return color;
        int low = 0, high = 255;
        while (low < high) {
            int mid = (low + high) / 2;
            if (contrast(mix(color, endpoint, mid / 255f), paper) < ratio) low = mid + 1;
            else high = mid;
        }
        return mix(color, endpoint, high / 255f);
    }

    private static int dp(Context context, float amount) {
        return Math.max(1, Math.round(context.getResources().getDisplayMetrics().density * amount));
    }

    private static GradientDrawable circle(int diameter, int fill) {
        GradientDrawable circle = new GradientDrawable();
        circle.setShape(GradientDrawable.OVAL);
        circle.setSize(diameter, diameter);
        circle.setColor(fill);
        return circle;
    }

    static void configureRadio(RadioButton button) {
        Context context = button.getContext();
        button.setButtonDrawable(new RadioIndicator(dp(context, 24), dp(context, 2.5f)));
        button.setPaddingRelative(button.getPaddingStart() + dp(context, 5), button.getPaddingTop(),
                button.getPaddingEnd(), button.getPaddingBottom());
    }

    private static final class RadioIndicator extends Drawable {
        private static final int[] CHECKED = {android.R.attr.state_checked};
        private final int diameter, stroke;
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private int ink = Color.BLACK, paper = Color.WHITE, alpha = 255;
        private boolean checked;

        RadioIndicator(int diameter, int stroke) {
            this.diameter = diameter;
            this.stroke = stroke;
        }

        void setColors(int ink, int paper) {
            this.ink = ink;
            this.paper = paper;
            invalidateSelf();
        }

        @Override public int getIntrinsicWidth() { return diameter; }
        @Override public int getIntrinsicHeight() { return diameter; }
        @Override public boolean isStateful() { return true; }

        @Override protected boolean onStateChange(int[] states) {
            boolean selected = StateSet.stateSetMatches(CHECKED, states);
            if (checked == selected) return false;
            checked = selected;
            invalidateSelf();
            return true;
        }

        @Override public void draw(Canvas canvas) {
            Rect bounds = getBounds();
            float x = bounds.exactCenterX(), y = bounds.exactCenterY();
            float radius = Math.min(bounds.width(), bounds.height()) * 0.5f;
            paint.setColor(ink);
            paint.setAlpha(alpha);
            paint.setStyle(checked ? Paint.Style.FILL : Paint.Style.STROKE);
            paint.setStrokeWidth(stroke);
            canvas.drawCircle(x, y, radius - stroke * 0.5f, paint);
            if (checked) {
                paint.setColor(paper);
                paint.setAlpha(alpha);
                paint.setStrokeCap(Paint.Cap.ROUND);
                canvas.drawLine(x - radius * 0.43f, y, x - radius * 0.13f, y + radius * 0.29f, paint);
                canvas.drawLine(x - radius * 0.13f, y + radius * 0.29f, x + radius * 0.45f, y - radius * 0.35f, paint);
            }
        }

        @Override public void setAlpha(int value) { alpha = value; invalidateSelf(); }
        @Override public void setColorFilter(ColorFilter filter) { paint.setColorFilter(filter); invalidateSelf(); }
        @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    }

    static SeekBar slider(Context context) {
        SeekBar slider = new SeekBar(context);
        GradientDrawable remaining = new GradientDrawable();
        remaining.setColor(Color.WHITE);
        remaining.setCornerRadius(dp(context,2));
        GradientDrawable filled = new GradientDrawable();
        filled.setColor(Color.WHITE);
        filled.setCornerRadius(dp(context,2));
        LayerDrawable rail = new LayerDrawable(new Drawable[]{remaining,
                new ClipDrawable(filled, Gravity.LEFT, ClipDrawable.HORIZONTAL)});
        rail.setId(0, android.R.id.background);
        rail.setId(1, android.R.id.progress);
        rail.setLayerHeight(0, dp(context,3));
        rail.setLayerHeight(1, dp(context,5));
        rail.setLayerGravity(0, Gravity.FILL_HORIZONTAL | Gravity.CENTER_VERTICAL);
        rail.setLayerGravity(1, Gravity.FILL_HORIZONTAL | Gravity.CENTER_VERTICAL);
        slider.setProgressDrawable(rail);
        slider.setThumbTintList(null);
        slider.setThumb(circle(dp(context,16), Color.WHITE));
        slider.setSplitTrack(false);
        return slider;
    }

    static void gradientTrack(SeekBar slider, int[] colors) {
        if (colors == null || colors.length < 2) return;
        GradientDrawable previous = gradientTracks.get(slider);
        if (previous != null) {
            previous.setColors(colors);
            return;
        }
        Context context = slider.getContext();
        int radius = dp(context, 2);
        GradientDrawable spectrum = new GradientDrawable(GradientDrawable.Orientation.LEFT_RIGHT, colors);
        spectrum.setCornerRadius(radius);
        ColorDrawable transparent = new ColorDrawable(Color.TRANSPARENT);
        LayerDrawable rail = new LayerDrawable(new Drawable[]{spectrum,
                new ClipDrawable(transparent, Gravity.LEFT, ClipDrawable.HORIZONTAL)});
        rail.setId(0, android.R.id.background);
        rail.setId(1, android.R.id.progress);
        rail.setLayerHeight(0, dp(context, 5));
        rail.setLayerHeight(1, dp(context, 5));
        rail.setLayerGravity(0, Gravity.FILL_HORIZONTAL | Gravity.CENTER_VERTICAL);
        rail.setLayerGravity(1, Gravity.FILL_HORIZONTAL | Gravity.CENTER_VERTICAL);
        slider.setProgressDrawable(rail);
        slider.setSplitTrack(false);
        gradientTracks.put(slider, spectrum);
    }

    void setWindow(Window window) {
        if (window == null) return;
        window.setStatusBarColor(background);
        window.setNavigationBarColor(background);
        if (Build.VERSION.SDK_INT >= 30 && window.getInsetsController() != null) {
            int flags=android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS |
                      android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
            window.getInsetsController().setSystemBarsAppearance(light?flags:0,flags);
        } else {
            View decor=window.getDecorView();
            int flags=View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR|View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            decor.setSystemUiVisibility((decor.getSystemUiVisibility()&~flags)|(light?flags:0));
        }
        apply(window.getDecorView());
    }

    void dialog(Dialog dialog, ReaderMenu menu) {
        Window window=dialog.getWindow();
        if(window==null)return;
        window.setBackgroundDrawable(new ColorDrawable(panel));
        View decor=window.getDecorView();
        apply(decor, menu);
        decor.getViewTreeObserver().addOnGlobalLayoutListener(()->apply(decor, menu));
    }

    private Drawable actionButton(Context context, int fill) {
        GradientDrawable surface = new GradientDrawable();
        surface.setColor(fill);
        surface.setCornerRadius(dp(context, 8));
        if (!light) surface.setStroke(dp(context, 1), mix(fill, controlInk, 0.27f));
        int ripple = (controlInk & 0x00ffffff) | 0x30000000;
        return new RippleDrawable(ColorStateList.valueOf(ripple), surface, null);
    }

    void apply(View view) {
        ReaderMenu menu = null;
        for (View at = view; at != null;
             at = at.getParent() instanceof View ? (View) at.getParent() : null) {
            if (at instanceof ReaderMenu) {
                menu = (ReaderMenu) at;
                break;
            }
        }
        apply(view, menu);
    }

    private void apply(View view, ReaderMenu menu) {
        if (view instanceof ReadingPreview) return;
        if (view instanceof ReaderMenu) menu = (ReaderMenu) view;
        if (menu != null && view.getVisibility() == View.GONE) return;
        boolean action = view instanceof Button && !(view instanceof CompoundButton);
        boolean menuAction = menu != null && action;
        int textInk = view instanceof ReaderMenu.StatusValue ? menuStatus : menuAction ? menuActionInk : ink;
        boolean staleText = view instanceof TextView
                && ((TextView) view).getTextColors().getDefaultColor() != textInk;
        if (styled.put(view, Boolean.TRUE) == null||staleText) {
            ColorStateList inkTint=ColorStateList.valueOf(ink);
            if (view instanceof TextView) {
                TextView text=(TextView)view;
                text.setTextColor(new ColorStateList(new int[][]{new int[]{-android.R.attr.state_enabled}, new int[0]},
                        new int[]{quiet,textInk}));
                text.setHintTextColor(quiet);
                text.setLinkTextColor(ink);
                text.setHighlightColor(track);
                if (!(view instanceof ClipboardActionButton)) text.setCompoundDrawableTintList(inkTint);
            }
            if (view instanceof ClipboardActionButton) {
                int endpoint=light?Color.BLACK:Color.WHITE;
                ((ClipboardActionButton)view).setIconColors(
                    minimumContrast(0xff00bde9,panel,endpoint,3.0f),
                    minimumContrast(0xffffa000,panel,endpoint,3.0f));
            }
            if (action) {
                view.setBackgroundTintList(null);
                view.setBackground(actionButton(view.getContext(), menuAction ? menuPanel : panel));
                view.setStateListAnimator(null);
                view.setElevation(dp(view.getContext(), 1.5f));
                if(Build.VERSION.SDK_INT>=28){
                    int shadow=light?Color.BLACK:controlInk;
                    view.setOutlineAmbientShadowColor(shadow);
                    view.setOutlineSpotShadowColor(shadow);
                }
            } else if (view instanceof EditText || view instanceof Spinner) {
                view.setBackgroundTintList(inkTint);
            } else if (view.getBackground() instanceof ColorDrawable) {
                view.setBackgroundColor(background);
            }
            if (Build.VERSION.SDK_INT>=29 && view instanceof EditText) {
                android.graphics.drawable.Drawable cursor=((EditText)view).getTextCursorDrawable();
                if(cursor!=null){cursor=cursor.mutate();cursor.setTint(ink);((EditText)view).setTextCursorDrawable(cursor);}
            }
            if (view instanceof SeekBar) {
                SeekBar slider = (SeekBar)view;
                if (!gradientTracks.containsKey(slider)) {
                    slider.setProgressTintList(ColorStateList.valueOf(controlInk));
                    slider.setProgressBackgroundTintList(ColorStateList.valueOf(sliderTrack));
                }
                if (slider.getThumb() instanceof GradientDrawable) {
                    GradientDrawable thumb = (GradientDrawable)slider.getThumb();
                    thumb.setColor(controlInk);
                    thumb.setStroke(dp(slider.getContext(), 2), background);
                } else {
                    slider.setThumbTintList(ColorStateList.valueOf(controlInk));
                }
            } else if (view instanceof ProgressBar) {
                ProgressBar progress=(ProgressBar)view;
                progress.setProgressTintList(inkTint);
                progress.setProgressBackgroundTintList(ColorStateList.valueOf(track));
                progress.setIndeterminateTintList(inkTint);
            }
            if (view instanceof RadioButton) {
                RadioButton button = (RadioButton)view;
                if (button.getButtonDrawable() instanceof RadioIndicator) {
                    ((RadioIndicator)button.getButtonDrawable()).setColors(controlInk, background);
                } else {
                    button.setButtonTintList(ColorStateList.valueOf(controlInk));
                }
            } else if (view instanceof SettingsCheckRow) {
                ((SettingsCheckRow)view).setColors(ink, menu == null ? background : menuPanel);
            } else if (view instanceof CompoundButton) {
                ((CompoundButton)view).setButtonTintList(inkTint);
            }
            if (view instanceof Switch) {
                ((Switch)view).setThumbTintList(inkTint);
                ((Switch)view).setTrackTintList(ColorStateList.valueOf(track));
            }
            if (view instanceof ListView) ((ListView)view).setDivider(new ColorDrawable(track));
            if (Build.VERSION.SDK_INT>=29 && view.isVerticalScrollBarEnabled()) {
                view.setVerticalScrollbarThumbDrawable(new ColorDrawable(quiet));
                view.setVerticalScrollbarTrackDrawable(new ColorDrawable(panel));
            }
        }
        if (menu != null) menu.scaleControl(view);
        if(view instanceof ViewGroup) {
            ViewGroup container=(ViewGroup)view;
            for(int i=0;i<container.getChildCount();i++)apply(container.getChildAt(i), menu);
        }
    }
}
