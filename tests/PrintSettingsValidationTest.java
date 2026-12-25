package com.bayfitt.reader.gpu;

import java.io.IOException;
import org.json.JSONObject;

public final class PrintSettingsValidationTest {
    private static void rejects(JSONObject settings) throws Exception {
        try {
            PrintSettingsValidation.validate(settings);
            throw new AssertionError("Invalid print settings were accepted: " + settings);
        } catch (IOException expected) {
            // The same shared gate remains in place for presets and final PDF entry points.
        }
    }

    public static void main(String[] args) throws Exception {
        rejects(new JSONObject().put("width", 100));
        rejects(new JSONObject().put("gutter", -1));
        rejects(new JSONObject().put("columns", new org.json.JSONArray("[false,false,false]")));
        System.out.println("Invalid width, negative gutter, and empty columns remain rejected.");
    }
}
