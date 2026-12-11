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
 byte[] fetch(ServerOrigin origin,JSONArray links,Set<String> selected,OwnerFetch.Control control)throws Exception {
  JSONArray result=new JSONArray();HashMap<String,JSONObject> metas=new HashMap<>();HashMap<String,String> packets=new HashMap<>();int bytes=2;
  if(links.length()>192)throw new IOException("This passage exceeds the linked-source preview bound");
  for(int n=0;n<links.length();n++){
   if(control.canceled())throw new IOException("Commentary canceled");JSONObject link=links.getJSONObject(n);String title=link.getString("index_title");if(!selected.contains(title))continue;
   JSONObject meta=metas.get(title);
   if(meta==null){
    meta=library.metadata(origin,title,control);
    metas.put(title,meta);
   }
   JSONArray sections=meta.getJSONArray("sections");String ref=link.getString("sourceRef");int chosen=-1,best=0;
   for(int i=0;i<sections.length();i++){String s=sections.getJSONObject(i).getString("ref");if((ref.equals(s)||ref.startsWith(s+":"))&&s.length()>best){chosen=i;best=s.length();}}
   if(chosen<0)continue;String key=title+"\n"+chosen;String packet=packets.get(key);
   if(packet==null){try{packet=new String(library.fetch(origin,meta,chosen,control),"UTF-8");packets.put(key,packet);}catch(IOException absent){if(control.canceled())throw absent;if(absent.getMessage()!=null&&(absent.getMessage().contains("HTTP 404")||absent.getMessage().contains("has no existing text")))continue;throw absent;}}
   JSONObject item=new JSONObject().put("link",link).put("packet",packet);bytes+=item.toString().getBytes("UTF-8").length;if(bytes>12000000)throw new IOException("Commentary snapshot exceeds bounded reader memory");result.put(item);
  }return result.toString().getBytes("UTF-8");
 }
}
