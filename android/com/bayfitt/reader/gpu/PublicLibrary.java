package com.bayfitt.reader.gpu;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import org.json.JSONArray;
import org.json.JSONObject;

/** Public API content is bound to the selected HTTPS origin and its catalog handles. */
final class PublicLibrary {
    private final TextCache cache;

    PublicLibrary(TextCache cache){this.cache=cache;}

    static JSONObject root(ServerOrigin origin,OwnerFetch.Control control)throws Exception{
        byte[] bytes=OwnerFetch.publicObject(origin,"/api/catalog.json",true,control);
        return checkedRoot(bytes);
    }

    private static JSONObject checkedRoot(byte[] bytes)throws Exception{
        JSONObject root=json(bytes,"root");
        if(root.getJSONArray("catalog").length()==0)throw new IOException("Public reader catalog is empty");
        return root;
    }

    private static JSONObject json(byte[] bytes,String kind)throws Exception{
        JSONObject value=new JSONObject(new String(bytes,StandardCharsets.UTF_8));
        if(value.optInt("schema")!=1||!kind.equals(value.optString("kind")))
            throw new IOException("Unsupported reader API object");
        return value;
    }

    private byte[] object(ServerOrigin origin,String family,JSONObject handle,OwnerFetch.Control control)throws Exception{
        return object(origin,family,handle,control,false);
    }

    private byte[] object(ServerOrigin origin,String family,JSONObject handle,OwnerFetch.Control control,
                          boolean cacheOnly)throws Exception{
        if(control.canceled())throw new IOException("Request canceled");
        String id=handle.getString("id"), sha=handle.getString("sha256");
        if(!id.matches("[0-9a-f]{32}")||!sha.matches("[0-9a-f]{64}")||!sha.startsWith(id))
            throw new IOException("Invalid public library object handle");
        String path="/api/"+family+"/"+id+".json";
        TextCache.Fetch download=()->OwnerFetch.publicObject(origin,path,false,control);
        TextCache.Verify verify=bytes->OwnerFetch.verifyDigest(bytes,sha);
        if(cache!=null){
            String key="public-api-v1\n"+origin.cacheKey()+"\n"+sha;
            if(!cacheOnly)return cache.get(key,download,verify);
            byte[] cached=cache.cached(key,verify);
            if(cached==null)throw new IOException("Cached catalog is incomplete");
            return cached;
        }
        byte[] bytes=download.get();
        verify.check(bytes);
        return bytes;
    }

    private static String rootCacheKey(ServerOrigin origin){
        return "public-api-root-v1\n"+origin.cacheKey();
    }

    JSONObject cachedCatalog(ServerOrigin origin,OwnerFetch.Control control)throws Exception{
        if(cache==null || !ServerOrigin.DEFAULT.equals(origin))return null;
        byte[] body=cache.cached(rootCacheKey(origin),PublicLibrary::checkedRoot);
        return body==null?null:catalog(origin,checkedRoot(body),control,true);
    }

    JSONObject catalog(ServerOrigin origin,OwnerFetch.Control control)throws Exception{
        if(cache==null || !ServerOrigin.DEFAULT.equals(origin))return catalog(origin,root(origin,control),control,false);
        // Commit the root only once the corresponding shards have been loaded and checked.
        JSONObject[] catalog=new JSONObject[1];
        cache.refresh(rootCacheKey(origin),()->{
            byte[] body=OwnerFetch.publicObject(origin,"/api/catalog.json",true,control);
            catalog[0]=catalog(origin,checkedRoot(body),control,false);
            if(control.canceled())throw new IOException("Request canceled");
            return body;
        }, ignored->{});
        return catalog[0];
    }

    private JSONObject catalog(ServerOrigin origin,JSONObject root,OwnerFetch.Control control,
                               boolean cacheOnly)throws Exception{
        JSONArray toc=new JSONArray(),works=new JSONArray();
        HashMap<String,JSONArray> contents=new HashMap<>();
        JSONArray shards=root.getJSONArray("catalog");
        for(int s=0;s<shards.length();s++){
            JSONArray rows=json(object(origin,"catalog",shards.getJSONObject(s),control,cacheOnly),"catalog").getJSONArray("works");
            for(int i=0;i<rows.length();i++){
                JSONObject work=rows.getJSONObject(i);
                JSONArray categories=work.getJSONArray("categories"),he=work.optJSONArray("heCategories");
                JSONArray parent=toc;
                String path="";
                for(int level=0;level<categories.length();level++){
                    String category=categories.getString(level);
                    path+="\n"+category;
                    JSONArray children=contents.get(path);
                    if(children==null){
                        children=new JSONArray();
                        parent.put(new JSONObject().put("category",category)
                            .put("heCategory",he==null?"":he.optString(level)).put("contents",children));
                        contents.put(path,children);
                    }
                    parent=children;
                }
                parent.put(work);
                works.put(work);
            }
        }
        if(works.length()!=root.getInt("works"))throw new IOException("Public catalog work count differs");
        return new JSONObject().put("toc",toc).put("publicWorks",works);
    }

    JSONObject metadata(ServerOrigin origin,JSONObject work,OwnerFetch.Control control)throws Exception{
        JSONObject meta=json(object(origin,"catalog",work.getJSONObject("work"),control),"work");
        if(!meta.getString("title").equals(work.getString("title")))throw new IOException("Public catalog title differs");
        JSONArray sections=new JSONArray(),index=meta.getJSONArray("index");
        for(int i=0;i<index.length();i++){
            JSONObject part=json(object(origin,"catalog",index.getJSONObject(i),control),"sections");
            if(!part.getString("book").equals(meta.getString("title")))throw new IOException("Wrong work in public section index");
            JSONArray rows=part.getJSONArray("sections");
            for(int n=0;n<rows.length();n++){
                JSONObject row=rows.getJSONObject(n);
                String ref=row.getString("ref");
                row.put("address",ref.substring(ref.lastIndexOf(' ')+1));
                sections.put(row);
            }
        }
        if(sections.length()!=work.getInt("sections"))throw new IOException("Public catalog section count differs");
        JSONArray versions=meta.getJSONArray("editions");
        for(int i=0;i<versions.length();i++){
            JSONObject version=versions.getJSONObject(i);
            version.put("edition",version.getString("title")).put("key",version.getString("id")).put("status","routable");
        }
        return meta.put("sections",sections).put("public",true);
    }

    byte[] passage(ServerOrigin origin,JSONObject meta,int index,String hebrew,String english,
                   OwnerFetch.Control control)throws Exception{
        JSONObject section=meta.getJSONArray("sections").getJSONObject(index);
        JSONArray handles=section.getJSONArray("parts"),parts=new JSONArray();
        for(int i=0;i<handles.length();i++){
            JSONObject handle=handles.getJSONObject(i);
            byte[] bytes=object(origin,"passages",handle,control);
            parts.put(new JSONObject().put("handle",handle).put("body",new String(bytes,StandardCharsets.UTF_8)));
        }
        return new JSONObject().put("format","public-v1").put("book",meta.getString("title"))
            .put("ref",section.getString("ref")).put("section",index).put("editions",meta.getJSONArray("editions"))
            .put("he",hebrew).put("en",english).put("parts",parts).toString().getBytes(StandardCharsets.UTF_8);
    }
}
