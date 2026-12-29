package com.bayfitt.reader.gpu;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.DashPathEffect;
import android.graphics.Paint;
import android.graphics.PathEffect;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.os.Handler;
import android.os.Looper;
import android.view.View;
import android.view.ViewTreeObserver;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.concurrent.LinkedBlockingDeque;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/** Local two-page preview rendered by the same native layout used by the reader. */
final class PrintSpreadPreview extends View {
    private static final int MAX_PREVIEW_WIDTH = 1440;
    private static final int PREVIEW_MASK = 0b111;
    private static final ThreadPoolExecutor RENDERER = new ThreadPoolExecutor(
            1, 1, 15L, TimeUnit.SECONDS, new LinkedBlockingDeque<>(1), runnable -> {
                Thread thread = new Thread(runnable, "print-spread-preview");
                thread.setDaemon(true);
                return thread;
            }, new ThreadPoolExecutor.DiscardOldestPolicy());

    static {
        RENDERER.allowCoreThreadTimeOut(true);
    }

    private static final class PageMetrics {
        final float scale;
        final float top;
        final float bottom;
        final float left;
        final float right;

        PageMetrics(float scale, float top, float bottom, float left, float right) {
            this.scale = scale;
            this.top = top;
            this.bottom = bottom;
            this.left = left;
            this.right = right;
        }

        float contentWidth(float pageWidth) {
            return Math.max(0, pageWidth - left - right);
        }
    }

    private static final class LayoutFrame {
        final float pageWidth;
        final float pageHeight;
        final float pageLeft;
        final float pageTop;
        final float gap;
        final float density;

        LayoutFrame(float pageWidth, float pageHeight, float pageLeft, float pageTop,
                float gap, float density) {
            this.pageWidth = pageWidth;
            this.pageHeight = pageHeight;
            this.pageLeft = pageLeft;
            this.pageTop = pageTop;
            this.gap = gap;
            this.density = density;
        }
    }

    private static final class PreviewSpec {
        final String options;
        final String key;
        final int width;
        final int mask;
        final float density;
        final boolean serif;

        PreviewSpec(String options, int width, int mask, float density, boolean serif) {
            this.options = options;
            this.width = width;
            this.mask = mask;
            this.density = density;
            this.serif = serif;
            this.key = options + '\u0000' + width + '\u0000'
                    + Float.floatToIntBits(density) + '\u0000' + mask + '\u0000' + serif;
        }
    }

    private final AppPalette palette;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Paint paper = paint(Color.WHITE, Paint.Style.FILL);
    private final Paint edge = paint(Color.GRAY, Paint.Style.STROKE);
    private final Paint marginFill = paint(Color.rgb(236, 238, 241), Paint.Style.FILL);
    private final Paint gutterFill = paint(Color.rgb(211, 220, 230), Paint.Style.FILL);
    private final Paint guide = paint(Color.rgb(70, 100, 130), Paint.Style.STROKE);
    private final Paint spine = paint(Color.GRAY, Paint.Style.STROKE);
    private final Paint uiInk = paint(Color.BLACK, Paint.Style.FILL);
    private final Paint label = paint(Color.BLACK, Paint.Style.FILL);
    private final Paint legend = paint(Color.BLACK, Paint.Style.FILL);
    private final Paint previewPaint = paint(Color.WHITE, Paint.Style.FILL);
    private final RectF pageRect = new RectF();
    private final RectF contentRect = new RectF();
    private final Rect visibleRect = new Rect();
    private final Runnable renderFrame = this::renderFrame;
    private final ViewTreeObserver.OnScrollChangedListener scrollListener = this::checkViewport;

    private PrintSpreadGeometry.Settings settings = defaults();
    private PrintSpreadGeometry.Spread spread;
    private String bindingLabel = "LEFT BINDING · READ →";
    private String dimensionsLabel = "";
    private String leftPageLabel = "Page 2";
    private String rightPageLabel = "Page 3";
    private String topBottomLabel = "";
    private String insideOutsideLabel = "";
    private String gutterLabel = "";
    private Integer englishLimit = 35;
    private Integer transliterationLimit = 0;
    private boolean englishHyphenation = true;
    private final double[] trackSizes = {18, 18, 18};
    private double baseSize = 18;
    private boolean trackSizesSet;
    private boolean posted;
    private boolean lastViewportVisible;
    private String renderedKey;
    private String pendingKey;
    private Bitmap leftPreview;
    private Bitmap rightPreview;
    private volatile long generation;
    private ViewTreeObserver scrollObserver;

    PrintSpreadPreview(Context context, AppPalette palette) {
        super(context);
        this.palette = palette;
        uiInk.setColor(palette.ink);
        spine.setColor(palette.ink);
        previewPaint.setFilterBitmap(true);
        edge.setStrokeWidth(dp(1));
        guide.setStrokeWidth(dp(1));
        PathEffect dash = new DashPathEffect(new float[]{dp(4), dp(3)}, 0);
        guide.setPathEffect(dash);
        spine.setStrokeWidth(dp(1));
        spine.setPathEffect(dash);
        label.setTextAlign(Paint.Align.CENTER);
        legend.setTextAlign(Paint.Align.CENTER);
        setContentDescription("Local shared-render facing-page print preview. Settings update without fetching document text.");
    }

    void setSettings(PrintSpreadGeometry.Settings updated) {
        if (updated == null) return;
        settings = updated;
        spread = null;
        cancelPending();
        requestPreview();
        invalidate();
    }

    void setTextOptions(Integer englishLimit, Integer transliterationLimit,
            boolean englishHyphenation) {
        this.englishLimit = limit(englishLimit);
        this.transliterationLimit = limit(transliterationLimit);
        this.englishHyphenation = englishHyphenation;
        cancelPending();
        requestPreview();
        invalidate();
    }

    void setTrackSizes(double hebrew, double transliteration, double english,
            double baseSize) {
        double safeBase = size(baseSize, 18);
        this.baseSize = safeBase;
        trackSizes[0] = size(hebrew, safeBase);
        trackSizes[1] = size(transliteration, safeBase);
        trackSizes[2] = size(english, safeBase);
        trackSizesSet = true;
        cancelPending();
        requestPreview();
        invalidate();
    }

    private static PrintSpreadGeometry.Settings defaults() {
        return new PrintSpreadGeometry.Settings(612, 792, false, 36, 36, 24, 24,
                0, 18, false, false, true, new boolean[]{true, true, true});
    }

    private static Integer limit(Integer value) {
        return value == null ? null : Math.max(0, Math.min(65, value));
    }

    private static double size(double value, double fallback) {
        if (!Double.isFinite(value)) value = fallback;
        return Math.max(8, Math.min(48, value));
    }

    private static Paint paint(int color, Paint.Style style) {
        Paint result = new Paint(Paint.ANTI_ALIAS_FLAG);
        result.setColor(color);
        result.setStyle(style);
        return result;
    }

    private float dp(float value) {
        return value * getResources().getDisplayMetrics().density;
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        if (spread == null) updateVisibleSpread();
        float density = getResources().getDisplayMetrics().density;
        canvas.drawColor(palette.panel);

        uiInk.setTypeface(Typeface.create(Typeface.DEFAULT, Typeface.BOLD));
        uiInk.setTextAlign(Paint.Align.CENTER);
        uiInk.setTextSize(dp(10));
        canvas.drawText(bindingLabel, getWidth() / 2f, dp(12), uiInk);
        uiInk.setTypeface(Typeface.DEFAULT);
        uiInk.setTextSize(dp(8));
        canvas.drawText(dimensionsLabel, getWidth() / 2f, dp(25), uiInk);

        LayoutFrame frame = layoutFrame(density);
        if (frame == null) return;
        float leftLabelY = frame.pageTop - dp(3);
        uiInk.setTextSize(dp(8));
        uiInk.setTypeface(Typeface.create(Typeface.DEFAULT, Typeface.BOLD));
        canvas.drawText(leftPageLabel, frame.pageLeft + frame.pageWidth / 2, leftLabelY, uiInk);
        canvas.drawText(rightPageLabel, frame.pageLeft + frame.pageWidth + frame.gap
                + frame.pageWidth / 2, leftLabelY, uiInk);

        drawPage(canvas, spread.left, frame.pageLeft, frame.pageTop,
                frame.pageWidth, frame.pageHeight, density, leftPreview);
        float rightLeft = frame.pageLeft + frame.pageWidth + frame.gap;
        drawPage(canvas, spread.right, rightLeft, frame.pageTop,
                frame.pageWidth, frame.pageHeight, density, rightPreview);

        float centerX = frame.pageLeft + frame.pageWidth + frame.gap / 2;
        canvas.drawLine(centerX, frame.pageTop, centerX, frame.pageTop + frame.pageHeight, spine);
        uiInk.setTextSize(dp(6));
        uiInk.setTypeface(Typeface.DEFAULT);
        canvas.save();
        canvas.rotate(-90, centerX, frame.pageTop + frame.pageHeight / 2);
        canvas.drawText("GUTTER GUIDE", centerX, frame.pageTop + frame.pageHeight / 2, uiInk);
        canvas.restore();

        drawLegend(canvas);
    }

    private void updateVisibleSpread() {
        spread = PrintSpreadGeometry.create(settings);
        bindingLabel = settings.rightBound ? "RIGHT BINDING · READ ←" : "LEFT BINDING · READ →";
        dimensionsLabel = PrintSpreadGeometry.pageSize(spread.left);
        leftPageLabel = "Page " + spread.left.number;
        rightPageLabel = "Page " + spread.right.number;
        topBottomLabel = "TOP " + PrintSpreadGeometry.measure(settings.top)
                + " · BOTTOM " + PrintSpreadGeometry.measure(settings.bottom);
        insideOutsideLabel = "INSIDE " + PrintSpreadGeometry.measure(settings.inside)
                + " · OUTSIDE " + PrintSpreadGeometry.measure(settings.outside);
        gutterLabel = "EXTRA GUTTER " + PrintSpreadGeometry.measure(settings.gutter);
        setContentDescription((settings.rightBound ? "Right-bound" : "Left-bound")
                + " local rendered print preview, pages " + spread.left.number + " and "
                + spread.right.number + ". Hebrew, transliteration, and English use the selected columns.");
    }

    private LayoutFrame layoutFrame(float density) {
        float gap = dp(10);
        float horizontalPad = dp(10);
        float header = dp(38);
        float footer = dp(42);
        float availableWidth = Math.max(0, getWidth() - 2 * horizontalPad - gap);
        float availableHeight = Math.max(0, getHeight() - header - footer);
        float aspect = (float) (spread.left.width / spread.left.height);
        float pageHeight = Math.min(availableHeight, availableWidth / (2 * aspect));
        float pageWidth = pageHeight * aspect;
        if (pageHeight <= 0 || pageWidth <= 0) return null;
        float pairWidth = pageWidth * 2 + gap;
        float pageLeft = (getWidth() - pairWidth) / 2f;
        float pageTop = header + (availableHeight - pageHeight) / 2f;
        return new LayoutFrame(pageWidth, pageHeight, pageLeft, pageTop, gap, density);
    }

    private PageMetrics pageMetrics(PrintSpreadGeometry.Page page, float width, float height) {
        float scale = width / (float) page.width;
        float top = Math.max(0, Math.min(height * .45f, (float) settings.top * scale));
        float bottom = Math.max(0, Math.min(height * .45f, (float) settings.bottom * scale));
        float left = Math.max(0, Math.min(width * .45f, (float) page.leftMargin * scale));
        float right = Math.max(0, Math.min(width * .45f, (float) page.rightMargin * scale));
        if (left + right > width - dp(1)) {
            float ratio = Math.max(0, width - dp(1)) / (left + right);
            left *= ratio;
            right *= ratio;
        }
        if (top + bottom > height - dp(1)) {
            float ratio = Math.max(0, height - dp(1)) / (top + bottom);
            top *= ratio;
            bottom *= ratio;
        }
        return new PageMetrics(scale, top, bottom, left, right);
    }

    private void drawPage(Canvas canvas, PrintSpreadGeometry.Page page, float x, float y,
            float width, float height, float density, Bitmap preview) {
        pageRect.set(x, y, x + width, y + height);
        canvas.drawRect(pageRect, paper);
        edge.setColor(palette.track);
        canvas.drawRect(pageRect, edge);

        PageMetrics metrics = pageMetrics(page, width, height);
        float contentLeft = x + metrics.left;
        float contentRight = x + width - metrics.right;
        float contentTop = y + metrics.top;
        float contentBottom = y + height - metrics.bottom;
        if (contentRight < contentLeft) contentRight = contentLeft;
        if (contentBottom < contentTop) contentBottom = contentTop;

        canvas.drawRect(x, y, x + width, y + metrics.top, marginFill);
        canvas.drawRect(x, y + height - metrics.bottom, x + width, y + height, marginFill);
        canvas.drawRect(x, y + metrics.top, x + metrics.left, y + height - metrics.bottom, marginFill);
        canvas.drawRect(x + width - metrics.right, y + metrics.top,
                x + width, y + height - metrics.bottom, marginFill);
        float gutter = Math.max(0, (float) settings.gutter * metrics.scale);
        if (page.insideOnLeft && gutter > 0) {
            float gutterRight = x + metrics.left;
            float gutterLeft = Math.max(x, gutterRight - gutter);
            canvas.drawRect(gutterLeft, y + metrics.top, gutterRight,
                    y + height - metrics.bottom, gutterFill);
        } else if (gutter > 0) {
            float gutterLeft = x + width - metrics.right;
            float gutterRight = Math.min(x + width, gutterLeft + gutter);
            canvas.drawRect(gutterLeft, y + metrics.top, gutterRight,
                    y + height - metrics.bottom, gutterFill);
        }

        contentRect.set(contentLeft, contentTop, contentRight, contentBottom);
        if (settings.showSample && preview != null && contentRect.width() > 0
                && contentRect.height() > 0 && preview.getWidth() > 0) {
            float renderedHeight = preview.getHeight() * contentRect.width() / preview.getWidth();
            RectF rendered = new RectF(contentRect.left, contentRect.top,
                    contentRect.right, contentRect.top + renderedHeight);
            canvas.save();
            canvas.clipRect(contentRect);
            canvas.drawBitmap(preview, null, rendered, previewPaint);
            canvas.restore();
        }

        canvas.drawLine(contentLeft, contentTop, contentRight, contentTop, guide);
        canvas.drawLine(contentLeft, contentBottom, contentRight, contentBottom, guide);
        canvas.drawLine(contentLeft, contentTop, contentLeft, contentBottom, guide);
        canvas.drawLine(contentRight, contentTop, contentRight, contentBottom, guide);

        float tiny = Math.max(dp(4), Math.min(dp(6), density * 6));
        label.setTextSize(tiny);
        label.setTypeface(Typeface.DEFAULT_BOLD);
        label.setTextAlign(Paint.Align.CENTER);
        canvas.drawText("T", x + width / 2, y + Math.max(tiny, metrics.top * .65f), label);
        canvas.drawText("B", x + width / 2,
                y + height - Math.max(1, metrics.bottom * .25f), label);
        float outsideCenter = page.insideOnLeft
                ? x + width - metrics.right * .5f : x + metrics.left * .5f;
        float insideCenter = page.insideOnLeft
                ? x + metrics.left * .5f : x + width - metrics.right * .5f;
        canvas.drawText("O", outsideCenter, y + (height + tiny) / 2, label);
        canvas.drawText("I", insideCenter, y + (height + tiny) / 2, label);
        if (gutter > dp(2)) {
            float gutterCenter = page.insideOnLeft
                    ? x + metrics.left - gutter * .5f
                    : x + width - metrics.right + gutter * .5f;
            canvas.drawText("G", gutterCenter, y + (height + tiny) / 2, label);
        }
    }

    private void drawLegend(Canvas canvas) {
        legend.setTextSize(dp(7.2f));
        legend.setColor(palette.ink);
        legend.setTypeface(Typeface.DEFAULT);
        float line = dp(10);
        float y = getHeight() - dp(4) - 2 * line;
        canvas.drawText(topBottomLabel, getWidth() / 2f, y, legend);
        canvas.drawText(insideOutsideLabel, getWidth() / 2f, y + line, legend);
        canvas.drawText(gutterLabel, getWidth() / 2f, y + 2 * line, legend);
    }

    @Override protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        scrollObserver = getViewTreeObserver();
        if (scrollObserver.isAlive()) scrollObserver.addOnScrollChangedListener(scrollListener);
        checkViewport();
    }

    @Override protected void onDetachedFromWindow() {
        if (scrollObserver != null && scrollObserver.isAlive()) {
            scrollObserver.removeOnScrollChangedListener(scrollListener);
        }
        scrollObserver = null;
        lastViewportVisible = false;
        cancelPending();
        super.onDetachedFromWindow();
    }

    @Override protected void onSizeChanged(int width, int height, int oldWidth, int oldHeight) {
        super.onSizeChanged(width, height, oldWidth, oldHeight);
        if (width != oldWidth || height != oldHeight) {
            cancelPending();
            requestPreview();
        }
    }

    @Override protected void onVisibilityChanged(View changedView, int visibility) {
        super.onVisibilityChanged(changedView, visibility);
        if (visibility == VISIBLE) checkViewport();
        else {
            lastViewportVisible = false;
            cancelPending();
        }
    }

    @Override protected void onWindowVisibilityChanged(int visibility) {
        super.onWindowVisibilityChanged(visibility);
        if (visibility == VISIBLE) checkViewport();
        else {
            lastViewportVisible = false;
            cancelPending();
        }
    }

    private boolean isInViewport() {
        if (!settings.showSample || !isShown() || getWidth() < 40 || getHeight() < 1) return false;
        return getGlobalVisibleRect(visibleRect) && !visibleRect.isEmpty();
    }

    private void checkViewport() {
        boolean visible = isInViewport();
        if (visible) requestPreview();
        else if (lastViewportVisible || pendingKey != null || posted) cancelPending();
        lastViewportVisible = visible;
    }

    private void requestPreview() {
        if (!settings.showSample || !isInViewport()) {
            if (pendingKey != null || posted) cancelPending();
            return;
        }
        if (posted) return;
        posted = true;
        postOnAnimation(renderFrame);
    }

    private void cancelPending() {
        generation++;
        pendingKey = null;
        if (posted) {
            removeCallbacks(renderFrame);
            posted = false;
        }
    }

    private void renderFrame() {
        posted = false;
        if (!isInViewport()) return;
        if (spread == null) updateVisibleSpread();
        float density = getResources().getDisplayMetrics().density;
        LayoutFrame frame = layoutFrame(density);
        if (frame == null) return;
        int mask = columnMask();
        if (mask == 0) return;

        PreviewSpec leftSpec = previewSpec(spread.left, frame, mask);
        PreviewSpec rightSpec = previewSpec(spread.right, frame, mask);
        if (leftSpec == null || rightSpec == null) return;
        String key = leftSpec.key + '\u0001' + rightSpec.key;
        if (key.equals(renderedKey) || key.equals(pendingKey)) return;

        final long ticket = ++generation;
        pendingKey = key;
        RENDERER.execute(() -> {
            Bitmap left = render(ticket, leftSpec);
            if (ticket != generation) return;
            if (left == null) {
                main.post(() -> finishFailedRequest(ticket, key));
                return;
            }
            Bitmap right = leftSpec.key.equals(rightSpec.key) ? left : render(ticket, rightSpec);
            if (ticket != generation) return;
            if (right == null) {
                main.post(() -> finishFailedRequest(ticket, key));
                return;
            }
            main.post(() -> finishRequest(ticket, key, left, right));
        });
    }

    private int columnMask() {
        int mask = 0;
        for (int i = 0; i < settings.columns.length; i++) {
            if (settings.columns[i]) mask |= 1 << i;
        }
        return mask & PREVIEW_MASK;
    }

    private PreviewSpec previewSpec(PrintSpreadGeometry.Page page, LayoutFrame frame, int mask) {
        PageMetrics metrics = pageMetrics(page, frame.pageWidth, frame.pageHeight);
        float contentWidth = metrics.contentWidth(frame.pageWidth);
        if (contentWidth <= 0) return null;
        float nativeDensity = Math.max(1f, Math.min(3f, frame.density));
        float nativeSize = Math.max(8f, Math.min(40f, nativeDensity * 15f));
        double pageSize = size(page.fontSize, baseSize);
        double minimumTargetPixels = Double.POSITIVE_INFINITY;
        for (int i = 0; i < trackSizes.length; i++) {
            if ((mask & (1 << i)) == 0) continue;
            minimumTargetPixels = Math.min(minimumTargetPixels,
                    effectiveSize(pageSize, i) * metrics.scale);
        }
        // Oversample small print sizes so the shared renderer's 4 px glyph floor
        // still yields visibly distinct 8–12 pt choices after fitting to paper.
        double desiredRenderScale = Math.min(1.0, minimumTargetPixels / 4.0);
        if (!Double.isFinite(desiredRenderScale) || desiredRenderScale <= 0) {
            desiredRenderScale = 1.0;
        }
        int width = Math.max(40, Math.min(MAX_PREVIEW_WIDTH,
                (int) Math.round(contentWidth / desiredRenderScale)));
        float renderScale = contentWidth / width;
        try {
            JSONArray scales = new JSONArray();
            for (int i = 0; i < trackSizes.length; i++) {
                double targetPixels = effectiveSize(pageSize, i) * metrics.scale;
                double trackScale = targetPixels / Math.max(.01, nativeSize * renderScale);
                scales.put(Double.isFinite(trackScale) && trackScale > 0 ? trackScale : 1.0);
            }
            JSONObject options = new JSONObject();
            options.put("compression_limit",
                    englishLimit == null ? JSONObject.NULL : englishLimit);
            options.put("transliteration_compression_limit",
                    transliterationLimit == null ? JSONObject.NULL : transliterationLimit);
            options.put("english_hyphenation", englishHyphenation);
            options.put("track_scales", scales);
            return new PreviewSpec(options.toString(), width, mask, nativeDensity, settings.serif);
        } catch (JSONException impossible) {
            return null;
        }
    }

    private double effectiveSize(double pageSize, int track) {
        return trackSizesSet
                ? size(trackSizes[track] * pageSize / baseSize, pageSize) : pageSize;
    }

    private Bitmap render(long ticket, PreviewSpec spec) {
        if (ticket != generation) return null;
        int face = spec.serif ? 1 : 0;
        int[] pixels = MainActivity.nativePreview(spec.options, spec.width, spec.density,
                0, face, face, true, spec.mask);
        if (ticket != generation || pixels == null || pixels.length < spec.width
                || pixels.length % spec.width != 0) return null;
        return Bitmap.createBitmap(pixels, spec.width, pixels.length / spec.width,
                Bitmap.Config.ARGB_8888);
    }

    private void finishFailedRequest(long ticket, String key) {
        if (ticket == generation && key.equals(pendingKey)) pendingKey = null;
    }

    private void finishRequest(long ticket, String key, Bitmap left, Bitmap right) {
        if (ticket != generation || !key.equals(pendingKey)) return;
        pendingKey = null;
        if (!isInViewport()) return;
        leftPreview = left;
        rightPreview = right;
        renderedKey = key;
        invalidate();
    }
}
