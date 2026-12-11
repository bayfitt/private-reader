package com.bayfitt.reader.gpu;

final class TripleTap {
    static final long MAX_GAP_MS=330;
    private final float radiusSquared;
    private long lastTime;
    private float lastX, lastY;
    private int count;

    TripleTap(float radius) {
        radiusSquared = radius * radius;
    }

    boolean tap(long now, float x, float y) {
        float dx = x - lastX, dy = y - lastY;
        if (count == 0 || now - lastTime > MAX_GAP_MS || now < lastTime || dx * dx + dy * dy > radiusSquared) {
            count = 0;
        }
        lastTime = now;
        lastX = x;
        lastY = y;
        if (++count < 3) return false;
        reset();
        return true;
    }

    void reset() {
        count = 0;
    }
}
