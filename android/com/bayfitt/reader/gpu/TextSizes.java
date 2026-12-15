package com.bayfitt.reader.gpu;

import java.io.DataInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.util.Collections;
import java.util.Map;
import java.util.WeakHashMap;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * APK-local PRSZ0001. Entries address immutable API objects by full SHA-256.
 * A work commits to its ordered indexes and, transitively, its ordered parts.
 * A later edition or an unknown snapshot can still be read without estimates.
 * Sizes are advisory. They never allocate a response or validate content.
 */
final class TextSizes {
    interface Asset { InputStream open() throws IOException; }
    private static final int HEADER=64, CATALOG=36, WORK=64, LIMIT=8*1024*1024;
    private static final int MAX_BODY=960_000;
    private Asset asset;
    private volatile ByteBuffer table;
    // Keys are the actual in-use metadata objects. No fields are added to the
    // signed handles used by print, caching, or the native passage verifier.
    private final Map<JSONObject,long[]> sections=Collections.synchronizedMap(new WeakHashMap<>());
    private final Map<JSONObject,Long> catalogs=Collections.synchronizedMap(new WeakHashMap<>());

    TextSizes(Asset asset) {this.asset=asset;}

    // Called on the catalog/metadata worker, never from an adapter or on scroll.
    synchronized void prepare() {
        if(asset==null)return;
        try(DataInputStream in=new DataInputStream(asset.open())) {
            ByteBuffer header=ByteBuffer.allocate(HEADER);
            in.readFully(header.array());
            int files=header.getInt(8), books=header.getInt(12), rows=header.getInt(16), parts=header.getInt(20);
            long length=HEADER+(long)files*CATALOG+(long)books*WORK+4L*parts;
            if(header.getLong(0)!=0x5052535a30303031L || files<=0 || books<=0 || rows<0
                    || parts<rows || length>LIMIT || header.getLong(24)<0)return;
            byte[] bytes=new byte[(int)length];
            System.arraycopy(header.array(),0,bytes,0,HEADER);
            in.readFully(bytes,HEADER,bytes.length-HEADER);
            if(in.read()==-1)table=ByteBuffer.wrap(bytes).asReadOnlyBuffer();
        }catch(IOException invalid) {
            // The app may be newer or older than its catalog.
        }finally{asset=null;}
    }

    private static int find(ByteBuffer data,JSONObject handle,int first,int count,int stride) {
        if(handle==null)return -1;
        String hash=handle.optString("sha256"), id=handle.optString("id");
        if(hash.length()!=64||id.length()!=32||!hash.startsWith(id))return -1;
        int lo=0,hi=count;
        while(lo<hi){
            int mid=(lo+hi)>>>1;
            int pos=first+mid*stride;
            int cmp=0;
            for(int i=0;i<32;i++){
                int a=Character.digit(hash.charAt(2*i),16), b=Character.digit(hash.charAt(2*i+1),16);
                if(a<0||b<0)return -1;
                cmp=(a*16+b)-(data.get(pos+i)&255);
                if(cmp!=0)break;
            }
            if(cmp==0)return pos;
            if(cmp<0)hi=mid;
            else lo=mid+1;
        }
        return -1;
    }

    private int work(JSONObject summary) {
        ByteBuffer data=table;
        if(data==null||summary==null)return -1;
        return find(data,summary.optJSONObject("work"),HEADER+data.getInt(8)*CATALOG,data.getInt(12),WORK);
    }

    long catalogBytes(JSONArray handles) {
        ByteBuffer data=table;
        if(data==null||handles.length()!=data.getInt(8))return -1;
        boolean[] seen=new boolean[handles.length()];
        long sum=0;
        for(int i=0;i<handles.length();i++){
            int at=find(data,handles.optJSONObject(i),HEADER,handles.length(),CATALOG);
            if(at<0||seen[(at-HEADER)/CATALOG])return -1;
            seen[(at-HEADER)/CATALOG]=true;
            int bytes=data.getInt(at+32);
            if(bytes<=0||bytes>MAX_BODY)return -1;
            sum+=bytes;
        }
        return sum;
    }

    void bindCatalog(JSONObject result,long expected,long actual) {
        if(expected>0&&expected==actual&&table!=null)catalogs.put(result,table.getLong(24));
    }
    long libraryBytes(JSONObject catalog) {
        Long total=catalogs.get(catalog);
        return total==null?-1:total;
    }
    long metadataBytes(JSONObject summary) {
        int pos=work(summary);
        return pos<0?-1:table.getLong(pos+36);
    }
    long workBytes(JSONObject summary) {
        int pos=work(summary);
        return pos<0?-1:table.getLong(pos+44);
    }

    // Build an O(1) lookup for this book once, when its verified indexes open.
    void bindWork(JSONObject summary,JSONObject meta,int headerBytes,long metaBytes) {
        int at=work(summary);
        if(at<0)return;
        ByteBuffer data=table;
        JSONArray rows=meta.optJSONArray("sections");
        if(rows==null||rows.length()!=data.getInt(at+60)||data.getInt(at+32)!=headerBytes
                ||data.getLong(at+36)!=metaBytes)return;
        int pos=data.getInt(at+52), count=data.getInt(at+56);
        int start=HEADER+CATALOG*data.getInt(8)+WORK*data.getInt(12);
        if(count<0||pos<start||pos+4L*count>data.limit())return;
        long[] sizes=new long[rows.length()];
        long total=0;
        for(int i=0;i<sizes.length;i++){
            JSONObject section=rows.optJSONObject(i);
            JSONArray parts=section==null?null:section.optJSONArray("parts");
            if(parts==null||parts.length()==0||parts.length()>count)return;
            for(int j=0;j<parts.length();j++,pos+=4){
                int bytes=data.getInt(pos);
                if(bytes<=0||bytes>MAX_BODY)return;
                sizes[i]+=bytes;
            }
            count-=parts.length();
            total+=sizes[i];
        }
        if(count==0&&total==data.getLong(at+44))sections.put(meta,sizes);
    }

    long sectionBytes(JSONObject meta,int index) {
        long[] sizes=sections.get(meta);
        return sizes!=null&&index>=0&&index<sizes.length?sizes[index]:-1;
    }
}
