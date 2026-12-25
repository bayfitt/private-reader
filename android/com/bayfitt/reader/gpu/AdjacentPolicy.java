package com.bayfitt.reader.gpu;

final class AdjacentPolicy {
    static int sections(float pixelsPerSecond, float viewHeight) {
        if (pixelsPerSecond > viewHeight * 5) return 4;
        if (pixelsPerSecond > viewHeight * 2) return 2;
        return 1;
    }

    static boolean near(double remainingPixels, float viewHeight, int sections) {
        return Double.isFinite(remainingPixels) && remainingPixels < viewHeight * (1.5 + sections * 0.7);
    }

    static int[] neighbors(int chapter, int chapters) {
        if (chapter < 1 || chapter > chapters || chapters == 1) return new int[0];
        if (chapter == 1) return new int[]{2};
        if (chapter == chapters) return new int[]{chapter - 1};
        return new int[]{chapter + 1, chapter - 1};
    }
}
