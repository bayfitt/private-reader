package com.bayfitt.reader.gpu;

import android.view.View;
import android.view.ViewConfiguration;
import android.widget.OverScroller;

final class FlingMotion implements Runnable {
    interface Scroll {
        void move(int delta, float speed);
    }

    private final View view;
    private final OverScroller physics;
    private final Scroll scroll;
    private int previous;

    FlingMotion(View view, Scroll scroll) {
        this.view = view;
        this.scroll = scroll;
        physics = new OverScroller(view.getContext());
    }

    void start(int velocity, float friction) {
        stop();
        previous = 0;
        physics.setFriction(ViewConfiguration.getScrollFriction() * friction);
        physics.fling(0, 0, 0, velocity, 0, 0, -2_000_000, 2_000_000);
        view.postOnAnimation(this);
    }

    void stop() {
        view.removeCallbacks(this);
        physics.forceFinished(true);
    }

    @Override public void run() {
        if (!view.isAttachedToWindow() || !physics.computeScrollOffset()) return;
        int position = physics.getCurrY();
        if (position != previous) scroll.move(position - previous, physics.getCurrVelocity());
        previous = position;
        if (!physics.isFinished()) view.postOnAnimation(this);
    }
}
