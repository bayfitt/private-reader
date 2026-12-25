package com.bayfitt.reader.gpu;

import java.net.URL;
import java.io.IOException;
import org.json.JSONArray;
import org.json.JSONObject;

public final class ReaderReleaseTest {
    static void check(boolean value) { if(!value) throw new AssertionError(); }
    static void reject(JSONObject metadata) throws Exception {
        try { new ReaderRelease(metadata); throw new AssertionError("accepted invalid release"); }
        catch(IOException expected) {}
    }
    public static void main(String[] args) throws Exception {
        String hash="sha256:f0fd966119a14996ab1829d45a9948e072c0a41a5ef87069d3f848033739f6ad";
        String url="https://github.com/bayfitt/private-reader/releases/download/v0.7.9/Private-Reader.apk";
        JSONObject asset=new JSONObject().put("size",35350649).put("state","uploaded")
            .put("name","Private-Reader.apk").put("digest",hash).put("browser_download_url",url);
        JSONArray assets=new JSONArray().put(new JSONObject().put("name","SHA256SUMS")).put(asset);
        JSONObject item=new JSONObject().put("tag_name","v0.7.9").put("draft",false)
            .put("prerelease",false).put("assets",assets);
        ReaderRelease release=new ReaderRelease(item);
        check(release.sha.equals(hash.substring(7)) && release.size==35350649);
        check(ReaderRelease.version("0.7.10")>ReaderRelease.version("0.7.9"));
        check(ReaderRelease.allowed(new URL(url)));
        check(!ReaderRelease.allowed(new URL("https://github.com.example.com/a")));
        check(!ReaderRelease.allowed(new URL("https://other@github.com/a")));
        check(!ReaderRelease.allowed(new URL("http://github.com/a")));
        asset.put("size",0);reject(item);
        asset.put("size",35350649).put("digest","sha256:");reject(item);
        asset.put("digest",hash).put("browser_download_url","https://github.com/wrong");reject(item);
        asset.put("browser_download_url",url);item.put("draft",true);reject(item);
        item.put("draft",false);assets.put(asset);reject(item);
    }
}
