package com.bayfitt.reader.gpu;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Rect;
import android.os.Handler;
import android.os.Looper;
import android.view.ViewTreeObserver;
import android.widget.ImageView;

import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.concurrent.LinkedBlockingDeque;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/** Small, live rendering of the three reading lanes used by compression settings. */
final class ReadingPreview extends ImageView {
    private static final int MAX_WIDTH = 960;
    private static final int PREVIEW_COLUMNS = 0b111;
    private static final int MAX_CACHED_BITMAPS = 3;
    private static final int MAX_CACHE_BYTES = 2 * 1024 * 1024;
    private static final ThreadPoolExecutor RENDERER = new ThreadPoolExecutor(
        1, 1, 15L, TimeUnit.SECONDS, new LinkedBlockingDeque<>(1), runnable -> {
            Thread thread = new Thread(runnable, "reader-preview");
            thread.setDaemon(true);
            return thread;
        }, new ThreadPoolExecutor.DiscardOldestPolicy());

    static {
        RENDERER.allowCoreThreadTimeOut(true);
    }

    private final Handler main = new Handler(Looper.getMainLooper());
    private final LinkedHashMap<String, Bitmap> cache = new LinkedHashMap<>(4, 0.75f, true);
    private final Runnable renderFrame = this::renderFrame;
    private final ViewTreeObserver.OnScrollChangedListener scrollListener = this::checkViewport;
    private String options;
    private int hebrew, english, latin;
    private boolean trope, posted, lastViewportVisible;
    private String renderedKey, pendingKey;
    private int cachedBytes;
    private volatile long generation;
    private ViewTreeObserver scrollObserver;

    ReadingPreview(Context context) {
        super(context);
        float density = getResources().getDisplayMetrics().density;
        setAdjustViewBounds(true);
        setMinimumHeight(Math.round(106 * density));
        setMaxHeight(Math.round(154 * density));
        setScaleType(ScaleType.FIT_CENTER);
        setContentDescription("Live compression preview");
    }

    void update(String options, int hebrew, int english, int latin, boolean trope, int columns) {
        this.options = options;
        this.hebrew = hebrew;
        this.english = english;
        this.latin = latin;
        this.trope = trope;
        // Keep all three tracks visible so both compression controls have feedback,
        // even when the reader has hidden a lane in the passage view.
        cancelPending();
        requestPreview();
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

    @Override protected void onSizeChanged(int width, int height, int previousWidth, int previousHeight) {
        super.onSizeChanged(width, height, previousWidth, previousHeight);
        if (width != previousWidth) {
            cancelPending();
            requestPreview();
        }
    }

    @Override protected void onVisibilityChanged(android.view.View view, int visibility) {
        super.onVisibilityChanged(view, visibility);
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
        if (!isShown() || getWidth() < 40 || getHeight() < 1) return false;
        for (android.view.View ancestor=this; ancestor!=null; ancestor=
                ancestor.getParent() instanceof android.view.View ? (android.view.View)ancestor.getParent() : null) {
            if (ancestor.getAlpha()==0f) return false;
        }
        Rect visible = new Rect();
        return getGlobalVisibleRect(visible) && !visible.isEmpty();
    }

    void refreshVisiblePreview() {
        checkViewport();
    }

    private void checkViewport() {
        boolean visible = isInViewport();
        if (visible) requestPreview();
        else if (lastViewportVisible || pendingKey != null || posted) cancelPending();
        lastViewportVisible = visible;
    }

    private void requestPreview() {
        if (options == null) return;
        if (!isInViewport()) {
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
        if (!isInViewport() || options == null) return;

        int width = Math.min(MAX_WIDTH, getWidth());
        float density = getResources().getDisplayMetrics().density;
        String key = keyFor(options, width, density, hebrew, english, latin, trope);
        if (key.equals(renderedKey) || key.equals(pendingKey)) return;

        Bitmap cached = cache.get(key);
        if (cached != null) {
            setImageBitmap(cached);
            renderedKey = key;
            return;
        }

        final long ticket = ++generation;
        pendingKey = key;
        final String requestOptions = options;
        final int requestHebrew = hebrew;
        final int requestEnglish = english;
        final int requestLatin = latin;
        final boolean requestTrope = trope;
        RENDERER.execute(() -> {
            if (ticket != generation) return;
            int[] pixels = MainActivity.nativePreview(requestOptions, width, density,
                requestHebrew, requestEnglish, requestLatin, requestTrope, PREVIEW_COLUMNS);
            if (pixels == null || pixels.length < width || pixels.length % width != 0) {
                main.post(() -> finishFailedRequest(ticket, key));
                return;
            }
            Bitmap bitmap = Bitmap.createBitmap(pixels, width, pixels.length / width,
                Bitmap.Config.ARGB_8888);
            main.post(() -> finishRequest(ticket, key, bitmap));
        });
    }

    private void finishFailedRequest(long ticket, String key) {
        if (ticket == generation && key.equals(pendingKey)) pendingKey = null;
    }

    private void finishRequest(long ticket, String key, Bitmap bitmap) {
        remember(key, bitmap);
        if (ticket != generation || !key.equals(pendingKey)) return;
        pendingKey = null;
        if (isInViewport() && key.equals(keyForCurrentSize())) {
            setImageBitmap(bitmap);
            renderedKey = key;
        }
    }

    private String keyForCurrentSize() {
        return keyFor(options, Math.min(MAX_WIDTH, getWidth()),
            getResources().getDisplayMetrics().density, hebrew, english, latin, trope);
    }

    private static String keyFor(String options, int width, float density,
            int hebrew, int english, int latin, boolean trope) {
        return options + '\u0000' + width + '\u0000' + Float.floatToIntBits(density)
            + '\u0000' + hebrew + '\u0000' + english + '\u0000' + latin
            + '\u0000' + trope + '\u0000' + PREVIEW_COLUMNS;
    }

    private void remember(String key, Bitmap bitmap) {
        int bytes = bitmap.getByteCount();
        if (bytes <= 0 || bytes > MAX_CACHE_BYTES) return;
        Bitmap previous = cache.put(key, bitmap);
        if (previous != null) cachedBytes -= previous.getByteCount();
        cachedBytes += bytes;
        Iterator<Map.Entry<String, Bitmap>> entries = cache.entrySet().iterator();
        while ((cache.size() > MAX_CACHED_BITMAPS || cachedBytes > MAX_CACHE_BYTES) && entries.hasNext()) {
            Map.Entry<String, Bitmap> oldest = entries.next();
            cachedBytes -= oldest.getValue().getByteCount();
            entries.remove();
        }
    }
}
