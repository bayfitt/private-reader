package com.bayfitt.reader.gpu;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.function.Consumer;
import java.util.function.Supplier;
import org.json.JSONObject;

final class PrintPresets {
    private final Supplier<String> read;
    private final Consumer<String> write;

    PrintPresets(Supplier<String> read, Consumer<String> write) {
        this.read=read;
        this.write=write;
    }

    void save(String rawName, JSONObject settings) throws Exception {
        String name=rawName.trim();
        if(name.isEmpty())throw new IllegalArgumentException("Enter a preset name");
        JSONObject checked=new JSONObject(settings.toString());
        PrintSettingsValidation.validate(checked);
        JSONObject stored=new JSONObject(read.get());
        stored.put(name,checked);
        write.accept(stored.toString());
    }

    List<String> names() throws Exception {
        List<String> result=new ArrayList<>();
        new JSONObject(read.get()).keys().forEachRemaining(result::add);
        Collections.sort(result,String.CASE_INSENSITIVE_ORDER);
        return result;
    }

    JSONObject load(String name) throws Exception {
        JSONObject stored=new JSONObject(read.get()).getJSONObject(name);
        PrintSettingsValidation.validate(stored);
        return new JSONObject(stored.toString());
    }
}
