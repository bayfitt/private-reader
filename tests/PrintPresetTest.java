package com.bayfitt.reader.gpu;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.Arrays;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONArray;
import org.json.JSONObject;

public final class PrintPresetTest {
    private static void require(boolean test,String message){
        if(!test)throw new AssertionError(message);
    }

    public static void main(String[] args) throws Exception {
        AtomicReference<String> store=new AtomicReference<>("{}");
        PrintPresets presets=new PrintPresets(store::get,store::set);
        JSONObject original=new JSONObject()
            .put("width",419.53).put("height",595.28).put("landscape",true)
            .put("paper",5).put("right_bound",true).put("serif",true)
            .put("size",16).put("title","Genesis 1").put("columns",new JSONArray("[true,true,true]"))
            .put("top",30).put("bottom",31).put("inside",29).put("outside",27).put("gutter",17)
            .put("startBook","Genesis").put("startCh",1).put("startV",1)
            .put("endBook","Genesis").put("endCh",1).put("endV",9)
            .put("overrideText","2:17").put("overrides",new JSONObject().put("2",17));
        String originalJson=original.toString();
        presets.save("  A5 landscape  ",original);
        original.put("size",48);
        presets.save("Letter",new JSONObject().put("width",612).put("size",18));
        PrintPresets reopened=new PrintPresets(store::get,store::set);
        require(reopened.names().equals(Arrays.asList("A5 landscape","Letter")),"Saved choices need to appear on reopening");
        JSONObject loaded=reopened.load("A5 landscape");
        require(loaded.toString().equals(originalJson),"Load must restore every saved setting without form edits");
        loaded.put("size",20);
        require(reopened.load("A5 landscape").getInt("size")==16,"Editing a restored preset must not rewrite it");
        try {
            reopened.save("   ",loaded);
            throw new AssertionError("Blank names must be rejected");
        }catch(IllegalArgumentException expected){}
        reopened.save("A5 landscape",loaded);
        require(reopened.names().size()==2,"Saving an existing name updates that choice");
        require(reopened.load("A5 landscape").getInt("size")==20,"Updated preset should persist");
        Files.write(Paths.get(args[0]),originalJson.getBytes(StandardCharsets.UTF_8));
        System.out.println("Saved, reopened, loaded all settings, replaced existing name, rejected blank name.");
    }
}
