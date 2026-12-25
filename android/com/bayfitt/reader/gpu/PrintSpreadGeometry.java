package com.bayfitt.reader.gpu;

import java.util.Locale;

/** Small, local geometry model for the settings sheet's facing-page preview. */
final class PrintSpreadGeometry {
    static final class Settings {
        final double width;
        final double height;
        final double top;
        final double bottom;
        final double inside;
        final double outside;
        final double gutter;
        final double pageTwoSize;
        final double pageThreeSize;
        final boolean landscape;
        final boolean rightBound;
        final boolean serif;
        final boolean showSample;
        final boolean[] columns;

        Settings(double width, double height, boolean landscape, double top, double bottom,
                double inside, double outside, double gutter, double fontSize,
                boolean rightBound, boolean serif, boolean showSample, boolean[] columns) {
            this(width, height, landscape, top, bottom, inside, outside, gutter, fontSize,
                    fontSize, rightBound, serif, showSample, columns);
        }

        Settings(double width, double height, boolean landscape, double top, double bottom,
                double inside, double outside, double gutter, double pageTwoSize, double pageThreeSize,
                boolean rightBound, boolean serif, boolean showSample, boolean[] columns) {
            this.width = width;
            this.height = height;
            this.landscape = landscape;
            this.top = top;
            this.bottom = bottom;
            this.inside = inside;
            this.outside = outside;
            this.gutter = gutter;
            this.pageTwoSize = pageTwoSize;
            this.pageThreeSize = pageThreeSize;
            this.rightBound = rightBound;
            this.serif = serif;
            this.showSample = showSample;
            boolean[] selected = columns == null
                    ? new boolean[]{true, true, true} : columns.clone();
            this.columns = selected.length == 3 ? selected : new boolean[]{true, true, true};
        }
    }

    static final class Page {
        final int number;
        final double width;
        final double height;
        final double leftMargin;
        final double rightMargin;
        final double fontSize;
        final boolean insideOnLeft;

        Page(int number, double width, double height, double leftMargin,
                double rightMargin, double fontSize, boolean insideOnLeft) {
            this.number = number;
            this.width = width;
            this.height = height;
            this.leftMargin = leftMargin;
            this.rightMargin = rightMargin;
            this.fontSize = fontSize;
            this.insideOnLeft = insideOnLeft;
        }
    }

    static final class Spread {
        final Page left;
        final Page right;
        final boolean rightBound;
        final String direction;

        Spread(Page left, Page right, boolean rightBound) {
            this.left = left;
            this.right = right;
            this.rightBound = rightBound;
            this.direction = rightBound ? "←" : "→";
        }
    }

    private PrintSpreadGeometry() {}

    static Spread create(Settings settings) {
        double width = Math.max(1, finite(settings.width));
        double height = Math.max(1, finite(settings.height));
        double pageWidth = settings.landscape
                ? Math.max(width, height)
                : Math.min(width, height);
        double pageHeight = settings.landscape
                ? Math.min(width, height)
                : Math.max(width, height);
        int leftNumber = settings.rightBound ? 3 : 2;
        int rightNumber = settings.rightBound ? 2 : 3;
        // The inner edge always faces the center seam; binding changes page order.
        Page left = page(leftNumber, pageWidth, pageHeight, false, settings);
        Page right = page(rightNumber, pageWidth, pageHeight, true, settings);
        return new Spread(left, right, settings.rightBound);
    }

    private static Page page(int number, double width, double height, boolean insideOnLeft,
            Settings settings) {
        double inner = Math.max(0, finite(settings.inside)) + Math.max(0, finite(settings.gutter));
        double outer = Math.max(0, finite(settings.outside));
        return new Page(number, width, height,
                insideOnLeft ? inner : outer,
                insideOnLeft ? outer : inner,
                number == 2 ? settings.pageTwoSize : settings.pageThreeSize,
                insideOnLeft);
    }

    static String measure(double points) {
        double inches = Math.max(0, finite(points)) / 72.0;
        double centimeters = inches * 2.54;
        return String.format(Locale.ROOT, "%.2f in / %.2f cm", inches, centimeters);
    }

    static String pageSize(Page page) {
        double widthIn = page.width / 72.0;
        double heightIn = page.height / 72.0;
        return String.format(Locale.ROOT, "%.2f × %.2f in (%.2f × %.2f cm)",
                widthIn, heightIn, widthIn * 2.54, heightIn * 2.54);
    }

    private static double finite(double value) {
        return Double.isFinite(value) ? value : 0;
    }
}
