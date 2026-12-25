package com.bayfitt.reader.gpu;

import java.io.IOException;
import java.net.URL;
import org.json.JSONArray;
import org.json.JSONObject;

/** Metadata only. The APK must also match the installed package and signing certificate. */
final class ReaderRelease {
    static final String REPO="bayfitt/private-reader";
    static final String LATEST="https://api.github.com/repos/"+REPO+"/releases/latest";
    static final long MAX_APK=256L*1024*1024;
    final String name,sha,url;
    final long size;

    ReaderRelease(JSONObject release) throws Exception {
        if(release.getBoolean("draft") || release.getBoolean("prerelease"))
            throw new IOException("Expected a stable release");
        String tag=release.getString("tag_name");
        name=tag.startsWith("v")?tag.substring(1):tag;
        version(name);
        url="https://github.com/"+REPO+"/releases/download/"+tag+"/Private-Reader.apk";
        JSONObject apk=null;
        JSONArray assets=release.getJSONArray("assets");
        for(int i=0;i<assets.length();i++) {
            JSONObject asset=assets.getJSONObject(i);
            if(!"Private-Reader.apk".equals(asset.getString("name"))) continue;
            if(apk!=null) throw new IOException("Duplicate Reader package");
            apk=asset;
        }
        if(apk==null || !"uploaded".equals(apk.getString("state"))
                || !url.equals(apk.getString("browser_download_url")))
            throw new IOException("No published Reader package");
        String digest=apk.getString("digest");
        size=apk.getLong("size");
        if(!digest.matches("sha256:[a-f0-9]{64}")||size<1||size>MAX_APK)
            throw new IOException("Invalid package size or digest");
        sha=digest.substring(7);
    }

    static long version(String name) throws IOException {
        if(name==null||!name.matches("[0-9]{1,5}\\.[0-9]{1,5}\\.[0-9]{1,5}"))
            throw new IOException("Invalid release version");
        long value=0;
        for(String part:name.split("\\."))value=value*100000+Long.parseLong(part);
        return value;
    }

    static boolean allowed(URL url) {
        String host=url.getHost();
        return "https".equals(url.getProtocol()) && url.getUserInfo()==null
            && (url.getPort()==-1||url.getPort()==443)
            && ("github.com".equals(host)||"api.github.com".equals(host)
                ||"release-assets.githubusercontent.com".equals(host)
                ||"objects.githubusercontent.com".equals(host));
    }
}
