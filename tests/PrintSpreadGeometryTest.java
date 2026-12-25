package com.bayfitt.reader.gpu;

public final class PrintSpreadGeometryTest {
    private static void require(boolean ok, String message) {
        if (!ok) throw new AssertionError(message);
    }

    private static PrintSpreadGeometry.Settings settings(boolean rightBound, boolean landscape) {
        return new PrintSpreadGeometry.Settings(612, 792, landscape, 36, 30,
                24, 18, 12, 20, rightBound, true, true,
                new boolean[]{true, false, true});
    }

    public static void main(String[] args) {
        PrintSpreadGeometry.Spread left = PrintSpreadGeometry.create(settings(false, false));
        require(left.left.number == 2 && left.right.number == 3,
                "Left binding must show page 2 on the left and page 3 on the right");
        require("→".equals(left.direction), "Left binding needs a left-to-right cue");
        require(left.left.leftMargin == 18 && left.left.rightMargin == 36,
                "Page 2 must put outside on its left and inside plus gutter on its right");
        require(left.right.leftMargin == 36 && left.right.rightMargin == 18,
                "Page 3 must put inside plus gutter on its left and outside on its right");

        PrintSpreadGeometry.Spread right = PrintSpreadGeometry.create(settings(true, false));
        require(right.left.number == 3 && right.right.number == 2,
                "Right binding must show page 3 on the left and page 2 on the right");
        require("←".equals(right.direction), "Right binding needs a right-to-left cue");
        require(right.left.leftMargin == 18 && right.left.rightMargin == 36,
                "Right-bound page 3 must put inside on its center-facing right edge");
        require(right.right.leftMargin == 36 && right.right.rightMargin == 18,
                "Right-bound page 2 must put inside on its center-facing left edge");
        PrintSpreadGeometry.Spread customText = PrintSpreadGeometry.create(
                new PrintSpreadGeometry.Settings(612, 792, false, 36, 30, 24, 18, 12,
                        23, 15, true, true, true, new boolean[]{true, true, true}));
        require(customText.left.fontSize == 15 && customText.right.fontSize == 23,
                "Text size follows the page number when binding reverses the spread");

        PrintSpreadGeometry.Spread landscape = PrintSpreadGeometry.create(settings(false, true));
        require(landscape.left.width == 792 && landscape.left.height == 612,
                "Landscape must use the selected paper dimensions in landscape orientation");
        require("1.00 in / 2.54 cm".equals(PrintSpreadGeometry.measure(72)),
                "Physical labels must convert points to inches and centimeters");
        require("8.50 × 11.00 in (21.59 × 27.94 cm)".equals(
                PrintSpreadGeometry.pageSize(left.left)), "Paper size labels must use the selected page geometry");

        System.out.println("Spread order, binding margins, orientation, and physical labels passed.");
    }
}
