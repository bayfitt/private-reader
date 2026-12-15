package com.bayfitt.reader.gpu;
import java.util.*;
import java.io.*;
import org.json.*;
/** Linked source discovery and bounded serial on-demand reads. Same origin and
 * production packet verifier as base text; no synthesis or source writes. */
final class CommentaryRepository {
 final LibraryRepository library;
 CommentaryRepository(LibraryRepository repository){library=repository;}
 JSONArray discover(ServerOrigin origin,String ref,OwnerFetch.Control control)throws Exception {
  JSONArray all=library.links(origin,ref,control).getJSONArray("links"),out=new JSONArray();
  for(int i=0;i<all.length();i++){JSONObject link=all.getJSONObject(i);if(link.optString("type").equals("commentary"))out.put(link);}return out;
 }
 // One passage can appear in many links. Count each requested section once,
 // while preserving the original link order and all references in the output.
 private static final class Source {
  final JSONObject meta;
  final int index;
  String packet;
  Source(JSONObject meta,int index){this.meta=meta;this.index=index;}
 }

 private static final class Batch implements OwnerFetch.Control {
  final OwnerFetch.Control owner;
  final int count;
  long expected,completed,network,body,received;
  int done;
  Batch(OwnerFetch.Control owner,int count,long expected){
   this.owner=owner;this.count=count;this.expected=expected;
   report();
  }
  public void opened(java.net.HttpURLConnection c){owner.opened(c);}
  public boolean canceled(){return owner.canceled();}
  public void measured(String unit,int n,int total,long bytes,long size,long wire){
   body=bytes;received=wire;
   if(size<0)expected=-1;
   report();
  }
  void finish(boolean missing){
   if(missing)expected=-1;
   completed+=body;network+=received;
   body=received=0;done++;report();
  }
  void report(){
   owner.measured("commentary sections",done,count,completed+body,expected,network+received);
  }
 }

 byte[] fetch(ServerOrigin origin,JSONArray links,Set<String> selected,OwnerFetch.Control control)throws Exception {
  if(links.length()>192)throw new IOException("This passage exceeds the linked-source preview bound");
  Map<String,JSONObject> metas=new HashMap<>();
  Map<String,Source> unique=new LinkedHashMap<>();
  Source[] sources=new Source[links.length()];
  long expected=0;
  for(int n=0;n<links.length();n++){
   if(control.canceled())throw new IOException("Commentary canceled");
   JSONObject link=links.getJSONObject(n);
   String title=link.getString("index_title");
   if(!selected.contains(title))continue;
   JSONObject meta=metas.get(title);
   if(meta==null){
    meta=library.metadata(origin,title,control);
    metas.put(title,meta);
   }
   JSONArray sections=meta.getJSONArray("sections");
   String ref=link.getString("sourceRef");
   int chosen=-1,best=0;
   for(int i=0;i<sections.length();i++){
    String s=sections.getJSONObject(i).getString("ref");
    if((ref.equals(s)||ref.startsWith(s+":"))&&s.length()>best){chosen=i;best=s.length();}
   }
   if(chosen<0)continue;
   String key=title+"\n"+chosen;
   Source source=unique.get(key);
   if(source==null){
    source=new Source(meta,chosen);
    unique.put(key,source);
    long size=library.sectionBytes(meta,chosen);
    expected=expected>=0&&size>=0?expected+size:-1;
   }
   sources[n]=source;
  }
  Batch batch=new Batch(control,unique.size(),expected);
  JSONArray result=new JSONArray();
  long bytes=2;
  for(int n=0;n<sources.length;n++){
   if(control.canceled())throw new IOException("Commentary canceled");
   Source source=sources[n];
   if(source==null)continue;
   if(source.packet==null){
    try{
     source.packet=new String(library.fetch(origin,source.meta,source.index,batch),"UTF-8");
    }catch(IOException absent){
     String message=absent.getMessage();
     if(control.canceled()||message==null||(!message.contains("HTTP 404")&&!message.contains("has no existing text")))throw absent;
     source.packet="";
    }
    batch.finish(source.packet.isEmpty());
   }
   if(source.packet.isEmpty())continue;
   JSONObject item=new JSONObject().put("link",links.getJSONObject(n)).put("packet",source.packet);
   bytes+=item.toString().getBytes("UTF-8").length+(result.length()==0?0:1);
   if(bytes>12000000)throw new IOException("Commentary snapshot exceeds bounded reader memory");
   result.put(item);
  }
  return result.toString().getBytes("UTF-8");
 }
}
