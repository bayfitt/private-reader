package com.bayfitt.reader.gpu;

import java.io.ByteArrayInputStream;
import java.io.File;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicInteger;
import org.json.JSONArray;
import org.json.JSONObject;

/** Runs against the normal Reader HTTP path, with a temporary, initially mixed cache. */
public final class TextSizesTest {
    private static void check(boolean value,String why) {
        if (!value) throw new AssertionError(why);
    }
    private static JSONObject handle(byte[] sha)throws Exception {
        StringBuilder hex=new StringBuilder();
        for(byte b:sha)hex.append(String.format(Locale.ROOT,"%02x",b & 255));
        return new JSONObject().put("id",hex.substring(0,32)).put("sha256",hex.toString());
    }
    private static byte[] digest(byte[] bytes)throws Exception {
        return MessageDigest.getInstance("SHA-256").digest(bytes);
    }
    private static TextSizes load(byte[] data) {
        TextSizes sizes=new TextSizes(()->new ByteArrayInputStream(data));
        sizes.prepare();
        return sizes;
    }
    private static byte[] part(int n) {
        byte[] raw=new byte[n];
        Arrays.fill(raw,(byte)' ');
        raw[0]='{';raw[n-1]='}';
        return raw;
    }
    public static void main(String[] args)throws Exception {
        byte[] root=digest(new byte[]{1}),book=digest(new byte[]{2});
        ByteBuffer b=ByteBuffer.allocate(176);
        b.putLong(0x5052535a30303031L).putInt(1).putInt(1).putInt(1).putInt(3)
            .putLong(1000).put(new byte[32]);
        b.put(root).putInt(170);
        b.put(book).putInt(100).putLong(250).putLong(1000).putInt(164).putInt(3).putInt(1);
        b.putInt(100).putInt(700).putInt(200);
        byte[] bytes=b.array();
        TextSizes sizes=load(bytes);
        JSONObject work=new JSONObject().put("work",handle(book));
        check(sizes.catalogBytes(new JSONArray().put(handle(root)))==170,"catalog");
        check(sizes.catalogBytes(new JSONArray().put(handle(book)))==-1,"changed catalog");
        check(sizes.workBytes(work)==1000 && sizes.metadataBytes(work)==250,"work totals");
        book[31]^=1;
        check(sizes.workBytes(new JSONObject().put("work",handle(book)))==-1,"full SHA required");
        check(load(Arrays.copyOf(bytes,175)).workBytes(work)==-1,"truncated index");
        byte[] bad=bytes.clone();
        ByteBuffer.wrap(bad).putInt(20,Integer.MAX_VALUE);
        check(load(bad).workBytes(work)==-1,"impossible part count");

        JSONArray parts=new JSONArray();
        byte[][] raw={part(100),part(700),part(200)};
        for(byte[] rec:raw)parts.put(handle(digest(rec)));
        JSONObject section=new JSONObject().put("ref","Test 1").put("parts",parts);
        JSONObject meta=new JSONObject().put("sections",new JSONArray().put(section))
                .put("title","Test").put("editions",new JSONArray());
        sizes.bindWork(work,meta,100,250);
        check(sizes.sectionBytes(meta,0)==1000,"multipart denominator");
        check(sizes.sectionBytes(meta,1)==-1,"out-of-range section");
        bad=bytes.clone();
        ByteBuffer.wrap(bad).putInt(152,Integer.MAX_VALUE);
        TextSizes corrupted=load(bad);
        corrupted.bindWork(work,meta,100,250);
        check(corrupted.sectionBytes(meta,0)==-1,"invalid part offset");
        File dir=Files.createTempDirectory("size-test-").toFile();
        TextCache cache=new TextCache(dir,1);
        ServerOrigin origin=ServerOrigin.DEFAULT;
        String first=parts.getJSONObject(0).getString("sha256");
        cache.get("public-api-v1\n"+origin.cacheKey()+"\n"+first,()->raw[0],p->OwnerFetch.verifyDigest(p,first));
        RequestScope requests=new RequestScope();
        RequestScope.Ticket ticket=requests.begin(origin);
        AtomicInteger calls=new AtomicInteger();
        try {
            OwnerFetch.setDefaultAccess((ServerOptionsTest.GetOnly)(o,url,accept,control)->{
                int i=calls.incrementAndGet();
                check(i<3,"cache hit must not fetch again");
                check(ticket.progress.expected==1000,"aggregate survives part change");
                check(ticket.progress.bytes==(i==1?100:800),"correct accumulated body");
                check(ticket.progress.network==(i==1?0:700),"cache excluded from network");
                ServerOptionsTest.Connection response;
                try {response=new ServerOptionsTest.Connection(url);}
                catch(Exception e){throw new java.io.IOException(e);}
                response.body=raw[i];response.length=raw[i].length;
                return response;
            });
            PublicLibrary reader=new PublicLibrary(cache,sizes);
            reader.passage(origin,meta,0,"","",ticket);
            check(ticket.progress.bytes==1000&&ticket.progress.network==900,"mixed source");
            RequestScope.Ticket next=requests.begin(origin);
            reader.passage(origin,meta,0,"","",next);
            check(calls.get()==2&&next.progress.network==0&&next.progress.percent(0,0)==100,"fully cached");
            System.out.println("Full-digest binding, bounds, multipart, mixed cache and offline percentages passed");
        } finally {
            OwnerFetch.setDefaultAccess(null);
            cache.clear();
            Files.delete(dir.toPath());
        }
    }
}
