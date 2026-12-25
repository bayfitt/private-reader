package com.bayfitt.reader.gpu;

import java.math.BigInteger;

/** Display-only options shared with host regression tests. */
final class ReaderSettings {
    static final int MIN_KELVIN = 800;
    static final int MAX_KELVIN = 6500;
    static final int TEMPERATURE_STEPS = 10000;
    static final int DEFAULT_COLUMN_GAP = 10;
    static final int MAX_COLUMN_GAP = 32;
    private static final int[] TEMPERATURE_MARKS = {MIN_KELVIN, 2300, 4000, MAX_KELVIN};

    private static final double RED_RECIPROCAL = 1.0 / MIN_KELVIN;
    private static final double WHITE_RECIPROCAL = 1.0 / MAX_KELVIN;

    static int clampKelvin(int kelvin) {
        return Math.max(MIN_KELVIN, Math.min(MAX_KELVIN, kelvin));
    }

    static int parseKelvin(String input, int fallback) {
        try {
            BigInteger number = new BigInteger(input.trim());
            return number.max(BigInteger.valueOf(MIN_KELVIN))
                    .min(BigInteger.valueOf(MAX_KELVIN)).intValue();
        } catch (NumberFormatException error) {
            return clampKelvin(fallback);
        }
    }

    // Equal slider steps represent equal changes in reciprocal temperature.
    // This gives the red end more physical travel per Kelvin.
    static int kelvinAt(int progress) {
        double fraction = Math.max(0, Math.min(TEMPERATURE_STEPS, progress))
                / (double) TEMPERATURE_STEPS;
        double reciprocal = RED_RECIPROCAL + fraction * (WHITE_RECIPROCAL - RED_RECIPROCAL);
        return clampKelvin((int) Math.round(1.0 / reciprocal));
    }

    static int progressAt(int kelvin) {
        double reciprocal = 1.0 / clampKelvin(kelvin);
        return (int) Math.round(TEMPERATURE_STEPS
                * (reciprocal - RED_RECIPROCAL) / (WHITE_RECIPROCAL - RED_RECIPROCAL));
    }

    static int stepTemperature(int kelvin, int direction) {
        return kelvinAt(progressAt(kelvin) + direction * (3 * TEMPERATURE_STEPS / 100));
    }

    static int fromPreviousSlider(int progress) {
        if (progress >= 8500) return MAX_KELVIN;
        return kelvinAt(Math.round(progress * TEMPERATURE_STEPS / 8500f));
    }

    // Each third of the track covers one temperature band. The profile still stores
    // reciprocal position, so adjusting the track leaves saved colors reproducible.
    static int menuKelvinAt(double fraction) {
        double scaled = Math.max(0, Math.min(1, fraction)) * 3;
        int band = Math.min(2, (int) scaled);
        return (int) Math.round(TEMPERATURE_MARKS[band] +
                (scaled - band) * (TEMPERATURE_MARKS[band + 1] - TEMPERATURE_MARKS[band]));
    }

    static double menuTemperatureFraction(double kelvin) {
        double bounded = Math.max(MIN_KELVIN, Math.min(MAX_KELVIN, kelvin));
        int band = bounded <= TEMPERATURE_MARKS[1] ? 0 : bounded <= TEMPERATURE_MARKS[2] ? 1 : 2;
        return (band + (bounded - TEMPERATURE_MARKS[band]) /
                (TEMPERATURE_MARKS[band + 1] - TEMPERATURE_MARKS[band])) / 3;
    }

    static int clampColumnGap(int dp) {
        return Math.max(0, Math.min(MAX_COLUMN_GAP, dp));
    }

    static float[] temperature(int kelvin) {
        int bounded = clampKelvin(kelvin);
        if (bounded == MIN_KELVIN) return new float[] {1, 0, 0};
        if (bounded == MAX_KELVIN) return new float[] {1, 1, 1};

        double hundreds = bounded / 100.0;
        double green = 99.4708025861 * Math.log(hundreds) - 161.1195681661;
        double blue = hundreds <= 19 ? 0 : 138.5177312231 * Math.log(hundreds - 10) - 305.0447927307;
        if (bounded < 1200) green *= (bounded - MIN_KELVIN) / 400.0;

        // Normalize the existing warm color curve to a neutral white endpoint.
        double whiteGreen = 99.4708025861 * Math.log(65) - 161.1195681661;
        double whiteBlue = 138.5177312231 * Math.log(55) - 305.0447927307;
        return new float[] {1, channel(green / whiteGreen), channel(blue / whiteBlue)};
    }

    private static float channel(double value) {
        return (float) Math.max(0, Math.min(1, value));
    }
}
