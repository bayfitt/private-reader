package com.bayfitt.reader.gpu;

import java.util.Arrays;

public final class ReaderSettingsTest {
    private static int assertions;

    private static void check(boolean condition, String message) {
        assertions++;
        if (!condition) throw new AssertionError(message);
    }

    public static void main(String[] args) {
        check(Arrays.equals(ReaderSettings.temperature(0), new float[] {1, 0, 0}), "red endpoint");
        check(Arrays.equals(ReaderSettings.temperature(10000), new float[] {1, 1, 1}), "white endpoint");
        check(ReaderSettings.parseKelvin("0", 2200) == 800, "lower typed clamp");
        check(ReaderSettings.parseKelvin("10000", 2200) == 6500, "upper typed clamp");
        check(ReaderSettings.parseKelvin("999999999999999999", 2200) == 6500, "overflow clamp");
        check(ReaderSettings.parseKelvin(" 2401 ", 2200) == 2401, "exact typed value");
        check(ReaderSettings.parseKelvin("", 2200) == 2200, "empty text preserves value");
        check(ReaderSettings.fromPreviousSlider(8500) == 6500, "legacy white endpoint");
        check(ReaderSettings.fromPreviousSlider(10000) == 6500, "legacy range migration");
        check(ReaderSettings.clampColumnGap(-1) == 0, "column gap lower bound");
        check(ReaderSettings.clampColumnGap(1000) == ReaderSettings.MAX_COLUMN_GAP, "column gap upper bound");

        int atRed = ReaderSettings.progressAt(850) - ReaderSettings.progressAt(800);
        int atWhite = ReaderSettings.progressAt(6500) - ReaderSettings.progressAt(6450);
        check(atRed > 10 * atWhite, "red end needs finer control");
        int previous = ReaderSettings.MIN_KELVIN;
        for (int i = 0; i <= ReaderSettings.TEMPERATURE_STEPS; i++) {
            int kelvin = ReaderSettings.kelvinAt(i);
            check(kelvin >= previous && kelvin <= ReaderSettings.MAX_KELVIN, "bounded monotonic slider");
            previous = kelvin;
        }
        check(previous == ReaderSettings.MAX_KELVIN, "slider reaches white");
        for (int k = ReaderSettings.MIN_KELVIN; k <= ReaderSettings.MAX_KELVIN; k++) {
            for (float component : ReaderSettings.temperature(k)) {
                check(component >= 0 && component <= 1, "channel bounds");
            }
            check(Math.abs(ReaderSettings.kelvinAt(ReaderSettings.progressAt(k)) - k) <= 3, "slider round trip");
        }
        for (int value : new int[]{900, 1600, 3500}) {
            int position=ReaderSettings.progressAt(value);
            int raised=ReaderSettings.progressAt(ReaderSettings.stepTemperature(value,1));
            int lowered=ReaderSettings.progressAt(ReaderSettings.stepTemperature(value,-1));
            check(Math.abs(raised-position-300)<=8, "3 percent slider up");
            check(Math.abs(position-lowered-300)<=8, "3 percent slider down");
        }
        check(ReaderSettings.stepTemperature(800,-1)==800, "red step clamp");
        check(ReaderSettings.stepTemperature(6500,1)==6500, "white step clamp");
        check(ReaderSettings.menuKelvinAt(1.0/3)==2300, "warm third");
        check(ReaderSettings.menuKelvinAt(2.0/3)==4000, "cool third");
        check(ReaderSettings.menuTemperatureFraction(1000)<0.05, "deep red has a short track");
        check(ReaderSettings.menuKelvinAt(0)==800, "menu warm endpoint");
        check(ReaderSettings.menuKelvinAt(1)==6500, "menu cool endpoint");
        for(int k=800;k<=6500;k++)
            check(ReaderSettings.menuKelvinAt(ReaderSettings.menuTemperatureFraction(k))==k,
                    "physical temperature entry round trip");
        System.out.println("Reader setting assertions passed: " + assertions);
    }
}
