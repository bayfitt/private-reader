package com.bayfitt.reader.gpu;

import java.io.IOException;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONObject;

/** Verifies hinted catalog reads stay within one shard and extra-only hints. */
public final class PublicLibraryHintsTest {
    private static final OwnerFetch.Control CONTROL = ServerOptionsTest.control();

    private static void check(boolean passed,String message){
        if(!passed)throw new AssertionError(message);
    }

    private static byte[] json(JSONObject value)throws Exception{
        return value.toString().getBytes(StandardCharsets.UTF_8);
    }

    private static String digest(byte[] bytes)throws Exception{
        StringBuilder result=new StringBuilder();
        for(byte value:MessageDigest.getInstance("SHA-256").digest(bytes))
            result.append(String.format(Locale.ROOT,"%02x",value&255));
        return result.toString();
    }

    private static JSONObject handle(byte[] bytes)throws Exception{
        String hash=digest(bytes);
        return new JSONObject().put("id",hash.substring(0,32)).put("sha256",hash);
    }

    private static String repeated(char value,int length){
        char[] chars=new char[length];
        java.util.Arrays.fill(chars,value);
        return new String(chars);
    }

    private static ServerOptionsTest.Connection connection(URL url,byte[] body)throws IOException{
        try{
            ServerOptionsTest.Connection connection=new ServerOptionsTest.Connection(url);
            connection.body=body;
            connection.length=body.length;
            return connection;
        }catch(Exception error){throw new IOException(error);}
    }

    private static byte[] shard(String title)throws Exception{
        JSONArray works=new JSONArray();
        if(title!=null)works.put(new JSONObject().put("title",title));
        return json(new JSONObject().put("schema",1).put("kind","catalog").put("works",works));
    }

    private static byte[] root(JSONObject... handles)throws Exception{
        JSONArray catalog=new JSONArray();
        for(JSONObject handle:handles)catalog.put(handle);
        return json(new JSONObject().put("schema",1).put("kind","root")
            .put("works",handles.length).put("catalog",catalog));
    }

    public static void main(String[] args)throws Exception{
        byte[] first=shard("Genesis"),second=shard("Exodus");
        JSONObject firstHandle=handle(first),secondHandle=handle(second);
        String firstId=firstHandle.getString("id");
        byte[] root=root(firstHandle,secondHandle);
        List<String> paths=new ArrayList<>();
        ServerOptionsTest.mock(url->{
            paths.add(url.getFile());
            byte[] body=url.getFile().equals("/api/catalog.json")?root
                :url.getFile().equals("/api/catalog/"+firstId+".json")?first:second;
            return connection(url,body);
        });
        JSONObject staleHint=new JSONObject().put("sha256",repeated('0',64))
            .put("_catalog_index",0).put("_catalog_count",2);
        JSONObject found=new PublicLibrary(null).work(ServerOrigin.DEFAULT,"Genesis",staleHint,CONTROL);
        check(found.optString("title").equals("Genesis"),"same-position hint resolves exact title");
        check(paths.size()==2&&paths.get(1).equals("/api/catalog/"+firstId+".json"),
            "stale digest fetches one position-matched shard only");

        paths.clear();
        ServerOptionsTest.mock(url->{
            paths.add(url.getFile());
            byte[] body=url.getFile().equals("/api/catalog.json")?root
                :url.getFile().equals("/api/catalog/"+firstId+".json")?first:second;
            return connection(url,body);
        });
        try{
            new PublicLibrary(null).work(ServerOrigin.DEFAULT,"Exodus",staleHint,CONTROL);
            throw new AssertionError("wrong-position title was silently resolved");
        }catch(IOException expected){
            check(paths.size()==2,"missing title does not scan later shards");
        }

        byte[] ordinary=shard("Genesis"),extra=shard("Private title");
        JSONObject ordinaryHandle=handle(ordinary),extraHandle=handle(extra);
        String ordinaryId=ordinaryHandle.getString("id"),extraId=extraHandle.getString("id");
        byte[] extraRoot=root(ordinaryHandle,secondHandle,extraHandle);
        paths.clear();
        ServerOptionsTest.mock(url->{
            paths.add(url.getFile());
            byte[] body=url.getFile().equals("/api/catalog.json")?extraRoot
                :url.getFile().equals("/api/catalog/"+extraId+".json")?extra
                :url.getFile().equals("/api/catalog/"+ordinaryId+".json")?ordinary:second;
            return connection(url,body);
        });
        JSONArray hints=new JSONArray()
            .put(new JSONObject().put("extra",false).put("sha256",ordinaryHandle.getString("sha256"))
                .put("_catalog_index",0).put("_catalog_count",3))
            .put(new JSONObject().put("extra",true).put("sha256",repeated('1',64))
                .put("_catalog_index",2).put("_catalog_count",3));
        JSONArray additions=new PublicLibrary(null).extraWorks(ServerOrigin.DEFAULT,hints,
            java.util.Collections.singleton("Genesis"),CONTROL);
        check(additions.length()==1&&additions.getJSONObject(0).optString("title").equals("Private title"),
            "extra shard adds its unknown title");
        check(paths.size()==2&&paths.get(1).equals("/api/catalog/"+extraId+".json"),
            "extra-only hints fetch one position-matched shard");
        OwnerFetch.setDefaultAccess(null);
        System.out.println("Verified exact-title lookup, no catalog scan, and extra-only shard selection");
    }
}
