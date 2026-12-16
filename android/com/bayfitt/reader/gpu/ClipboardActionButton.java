package com.bayfitt.reader.gpu;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.drawable.Drawable;
import android.widget.Button;

/** Text buttons with distinct, high-contrast copy and paste clipboard marks. */
final class ClipboardActionButton extends Button {
    private final boolean paste;
    private final ClipboardMark mark;

    private ClipboardActionButton(Context context, String label, boolean paste, Runnable action) {
        super(context);
        this.paste = paste;
        setText(label);
        setAllCaps(false);
        setCompoundDrawablePadding(dp(context, 8));
        mark = (ClipboardMark)icon(context, paste);
        Drawable icon = mark;
        icon.setBounds(0, 0, icon.getIntrinsicWidth(), icon.getIntrinsicHeight());
        setCompoundDrawablesRelative(icon, null, null, null);
        setContentDescription(label);
        setOnClickListener(view -> action.run());
    }

    static ClipboardActionButton copy(Context context, String label, Runnable action) {
        return new ClipboardActionButton(context, label, false, action);
    }

    static ClipboardActionButton paste(Context context, String label, Runnable action) {
        return new ClipboardActionButton(context, label, true, action);
    }

    static Drawable icon(Context context, boolean paste) {
        return new ClipboardMark(dp(context, 24), paste);
    }

    void setIconColors(int copyColor, int pasteColor) {
        mark.setColor(paste ? pasteColor : copyColor);
    }

    private static int dp(Context context, int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }

    private static final class ClipboardMark extends Drawable {
        private final int size;
        private final boolean paste;
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);

        ClipboardMark(int size, boolean paste) {
            this.size = size;
            this.paste = paste;
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(Math.max(1.6f, size * 0.075f));
            paint.setStrokeCap(Paint.Cap.ROUND);
            paint.setStrokeJoin(Paint.Join.ROUND);
            setColor(paste ? 0xffffc857 : 0xff00d9f5);
        }

        void setColor(int color) { paint.setColor(color); invalidateSelf(); }

        @Override public int getIntrinsicWidth() { return size; }
        @Override public int getIntrinsicHeight() { return size; }

        @Override public void draw(Canvas canvas) {
            Rect b = getBounds();
            canvas.save();
            canvas.translate(b.left, b.top);
            canvas.scale(b.width() / 24f, b.height() / 24f);
            if (paste) {
                canvas.drawRoundRect(5.5f, 5.5f, 19f, 22f, 1.6f, 1.6f, paint);
                canvas.drawRoundRect(9f, 2.5f, 16f, 8f, 1.5f, 1.5f, paint);
                canvas.drawLine(9f, 12f, 16f, 12f, paint);
                canvas.drawLine(9f, 16f, 16f, 16f, paint);
                canvas.drawLine(9f, 19f, 13.5f, 19f, paint);
            } else {
                canvas.drawRoundRect(3f, 3f, 16.5f, 17.5f, 1.6f, 1.6f, paint);
                canvas.drawRoundRect(7.5f, 7f, 21f, 21.5f, 1.6f, 1.6f, paint);
            }
            canvas.restore();
        }

        @Override public void setAlpha(int alpha) { paint.setAlpha(alpha); invalidateSelf(); }
        @Override public void setColorFilter(android.graphics.ColorFilter filter) {
            paint.setColorFilter(filter);
            invalidateSelf();
        }
        @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    }
}
