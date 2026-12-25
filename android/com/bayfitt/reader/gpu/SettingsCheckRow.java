package com.bayfitt.reader.gpu;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.drawable.Drawable;
import android.view.Gravity;
import android.widget.CheckBox;
import android.widget.CompoundButton;

/** A full-width, accessible settings checkbox with a generous touch target. */
final class SettingsCheckRow extends CheckBox {
    private final Indicator indicator;

    SettingsCheckRow(Context context, CharSequence label, boolean checked,
                     CompoundButton.OnCheckedChangeListener listener) {
        super(context);
        float density = getResources().getDisplayMetrics().density;
        int size = Math.round(34 * density);
        indicator = new Indicator(size, Math.max(2, Math.round(2 * density)));
        setButtonDrawable(indicator);
        setButtonTintList(null);
        setText(label);
        setTextSize(18);
        setGravity(Gravity.CENTER_VERTICAL);
        setMinHeight(Math.round(56 * density));
        setMinimumHeight(Math.round(56 * density));
        setPadding(Math.round(12 * density), 0, Math.round(12 * density), 0);
        setChecked(checked);
        if (listener != null) setOnCheckedChangeListener(listener);
    }

    void setColors(int foreground, int background) {
        indicator.setColors(foreground, background);
    }

    private static final class Indicator extends Drawable {
        private static final int[] CHECKED = {android.R.attr.state_checked};
        private final int size, stroke;
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private int foreground = Color.WHITE, background = Color.BLACK, alpha = 255;
        private boolean checked;

        Indicator(int size, int stroke) {
            this.size = size;
            this.stroke = stroke;
        }

        void setColors(int foreground, int background) {
            this.foreground = foreground;
            this.background = background;
            invalidateSelf();
        }

        @Override public int getIntrinsicWidth() { return size; }
        @Override public int getIntrinsicHeight() { return size; }
        @Override public boolean isStateful() { return true; }

        @Override protected boolean onStateChange(int[] states) {
            boolean next = android.util.StateSet.stateSetMatches(CHECKED, states);
            if (checked == next) return false;
            checked = next;
            invalidateSelf();
            return true;
        }

        @Override public void draw(Canvas canvas) {
            Rect bounds = getBounds();
            float inset = stroke * 0.5f;
            float left = bounds.left + inset, top = bounds.top + inset;
            float right = bounds.right - inset, bottom = bounds.bottom - inset;
            paint.setStyle(checked ? Paint.Style.FILL : Paint.Style.STROKE);
            paint.setStrokeWidth(stroke);
            paint.setColor(foreground);
            paint.setAlpha(alpha);
            float radius = Math.max(2, stroke * 1.8f);
            canvas.drawRoundRect(left, top, right, bottom, radius, radius, paint);
            if (checked) {
                paint.setStyle(Paint.Style.STROKE);
                paint.setStrokeWidth(Math.max(stroke, size * 0.1f));
                paint.setStrokeCap(Paint.Cap.ROUND);
                paint.setStrokeJoin(Paint.Join.ROUND);
                paint.setColor(background);
                canvas.drawLine(bounds.left + size * 0.25f, bounds.top + size * 0.52f,
                    bounds.left + size * 0.43f, bounds.top + size * 0.69f, paint);
                canvas.drawLine(bounds.left + size * 0.43f, bounds.top + size * 0.69f,
                    bounds.left + size * 0.76f, bounds.top + size * 0.32f, paint);
            }
        }

        @Override public void setAlpha(int value) { alpha = value; invalidateSelf(); }
        @Override public void setColorFilter(android.graphics.ColorFilter filter) {
            paint.setColorFilter(filter);
            invalidateSelf();
        }
        @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    }
}
