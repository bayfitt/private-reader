package com.bayfitt.reader.gpu;
import org.json.*;
import java.io.*;
import java.util.*;
/** On-demand structured library access with a private verified cache.
 * The asset reader is used by legacy snapshot verification tools. */
final class LibraryRepository {
 interface Assets {byte[] read(String key)throws Exception;}
 final Assets assets;final JSONObject pins;private final TextCache cache;
 volatile Map<String,JSONObject> works=Collections.emptyMap();
 private final LinkedHashMap<String,JSONObject> legacyWorks=new LinkedHashMap<>();
 private final LinkedHashMap<String,Integer> legacyOrdinals=new LinkedHashMap<>();
 private final PublicLibrary publicLibrary;
 final TextSizes sizes;
 // Only keep small, verified link replies for this catalog. Never retain failures
 // or mix hubs, and recheck the signed-in app's link pins on every use.
 private final LinkedHashMap<String,byte[]> recentLinks=new LinkedHashMap<>(32,.75f,true);
 private JSONObject linksCatalog;
 LibraryRepository(TextCache cache)throws Exception{this(null,cache);}
 LibraryRepository(Assets assets)throws Exception{this(assets,null);}
 LibraryRepository(Assets assets,TextCache cache)throws Exception{this(assets,cache,new TextSizes(null));}
 LibraryRepository(Assets assets,TextCache cache,TextSizes sizes)throws Exception{
  this.assets=assets;this.cache=cache;this.sizes=sizes;publicLibrary=new PublicLibrary(cache,sizes);pins=checked(LibraryBridge.pins());
  JSONArray source=pins.getJSONArray("works");
  for(int i=0;i<source.length();i++){
   JSONObject work=source.getJSONObject(i);
   legacyWorks.put(work.getString("title"),work);
   legacyOrdinals.put(work.getString("title"),i);
  }
  useCatalog(null);
 }
 void useCatalog(JSONObject data)throws JSONException{
  synchronized(recentLinks){
   if(linksCatalog!=data){recentLinks.clear();linksCatalog=data;}
  }
  JSONArray chosen=data==null?null:data.optJSONArray("publicWorks");
  if(chosen==null){
   works=Collections.unmodifiableMap(new LinkedHashMap<>(legacyWorks));
   return;
  }
  Map<String,JSONObject> next=new LinkedHashMap<>(legacyWorks);
  for(int i=0;i<chosen.length();i++){
   JSONObject work=chosen.getJSONObject(i);
   next.put(work.getString("title"),work);
  }
  works=Collections.unmodifiableMap(next);
 }
 JSONObject localCatalog()throws JSONException{
  JSONArray toc=new JSONArray(),publicWorks=new JSONArray();
  HashMap<String,JSONArray> contents=new HashMap<>();
  for(JSONObject work:works.values()){
   publicWorks.put(work);
   JSONArray categories=work.optJSONArray("categories"),he=work.optJSONArray("heCategories");
   if(categories==null||categories.length()==0)continue;
   JSONArray parent=toc;
   String path="";
   for(int level=0;level<categories.length();level++){
    String category=categories.optString(level);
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
  }
  return new JSONObject().put("kind","local-catalog-v1").put("toc",toc).put("publicWorks",publicWorks);
 }
 JSONObject shardHint(String title)throws JSONException{
  Integer ordinal=legacyOrdinals.get(title);
  JSONArray hints=pins.optJSONArray("catalogShards");
  if(ordinal==null||hints==null)return null;
  for(int i=0;i<hints.length();i++){
   JSONObject hint=hints.optJSONObject(i);
   JSONArray ordinals=hint==null?null:hint.optJSONArray("works");
   if(ordinals==null)continue;
   for(int n=0;n<ordinals.length();n++)if(ordinals.optInt(n,-1)==ordinal)
    return positionedShardHint(hint,i,hints.length());
  }
  return null;
 }
 JSONArray extraShardHints()throws JSONException{
  JSONArray found=new JSONArray(),hints=pins.optJSONArray("catalogShards");
  if(hints==null)return found;
  for(int i=0;i<hints.length();i++){
   JSONObject hint=hints.optJSONObject(i);
   if(hint!=null&&hint.optBoolean("extra"))found.put(positionedShardHint(hint,i,hints.length()));
  }
  return found;
 }
 private static JSONObject positionedShardHint(JSONObject hint,int index,int count)throws JSONException{
  return new JSONObject(hint.toString()).put("_catalog_index",index).put("_catalog_count",count);
 }
 JSONArray publicAdditions(ServerOrigin origin,OwnerFetch.Control control)throws Exception{
  return publicLibrary.extraWorks(origin,extraShardHints(),works.keySet(),control);
 }
 synchronized void addPublicWorks(JSONArray additions)throws JSONException{
  Map<String,JSONObject> next=new LinkedHashMap<>(works);
  for(int i=0;i<additions.length();i++){
   JSONObject work=additions.getJSONObject(i);
   String title=work.getString("title");
   if(!next.containsKey(title))next.put(title,work);
  }
  works=Collections.unmodifiableMap(next);
 }
 static JSONObject checked(String text)throws Exception{JSONObject j=new JSONObject(text);if(j.has("error"))throw new IOException(j.getString("error"));return j;}
 JSONObject cachedCatalog(ServerOrigin origin,OwnerFetch.Control control)throws Exception{
  return publicLibrary.cachedCatalog(origin,control);
 }
 JSONObject catalog(ServerOrigin origin,OwnerFetch.Control control)throws Exception{
  try{return publicLibrary.catalog(origin,control);}
  catch(OwnerFetch.MissingPublicCatalog privateReplica){
   if(assets==null)throw privateReplica;
  }
  byte[] bytes=cache==null?OwnerFetch.library(origin,control):
   cache.get("catalog-v1\n"+origin.cacheKey(),()->OwnerFetch.library(origin,control),body->checked(LibraryBridge.catalog(body)));
  return checked(LibraryBridge.catalog(bytes));
 }
 boolean hasLegacyWork(String title){return legacyWorks.containsKey(title);}
 long sectionBytes(JSONObject meta,int index){return sizes.sectionBytes(meta,index);}
 JSONObject metadata(String title)throws Exception{JSONObject work=legacyWorks.get(title);if(work==null)throw new IOException("Work is outside this server's verified catalog");return checked(LibraryBridge.metadata(assets.read(work.optString("default_edition_key",work.getString("key")))));}
 JSONObject publicMetadata(ServerOrigin origin,JSONObject work,OwnerFetch.Control control)throws Exception{
  JSONObject routed=work;
  if(!routed.has("work"))routed=publicLibrary.work(origin,work.getString("title"),shardHint(work.getString("title")),control);
  return publicLibrary.metadata(origin,routed,control).put("origin",origin.cacheKey());
 }
 JSONObject metadata(ServerOrigin origin,String title,OwnerFetch.Control control)throws Exception{
  if(assets!=null)return metadata(title);
  JSONObject work=works.get(title);
  if(work==null)throw new IOException("Linked work is outside the selected server's catalog");
  return publicMetadata(origin,work,control);
 }
 JSONObject edition(String title,int index)throws Exception {JSONObject w=legacyWorks.get(title);JSONObject e=w.getJSONArray("editions").getJSONObject(index);return checked(LibraryBridge.metadata(assets.read(e.getString("key"))));}
 JSONObject links(ServerOrigin origin,String ref,OwnerFetch.Control control)throws Exception{
  if(control.canceled())throw new IOException("Commentary canceled");
  String key=origin.cacheKey()+"\n"+ref;
  byte[] body;
  JSONObject catalog;
  synchronized(recentLinks){catalog=linksCatalog;body=recentLinks.get(key);}
  boolean fresh=body==null;
  if(fresh)body=OwnerFetch.related(origin,ref,control);
  JSONObject verified=checked(LibraryBridge.links(ref,body));
  if(control.canceled())throw new IOException("Commentary canceled");
  if(fresh&&body.length<=32768)synchronized(recentLinks){
   if(catalog==linksCatalog){
    recentLinks.put(key,body);
    if(recentLinks.size()>32)recentLinks.remove(recentLinks.keySet().iterator().next());
   }
  }
  control.measured("link indexes",1,1,body.length);
  return verified;
 }
 byte[] fetch(ServerOrigin origin,JSONObject metadata,int section,OwnerFetch.Control control)throws Exception{
  if(metadata.optBoolean("public"))return fetchPublic(origin,metadata,section,"","",control);
  return fetchSelected(origin,metadata,section,false,control);
 }
 byte[] fetchSample(ServerOrigin origin,JSONObject metadata,int sample,OwnerFetch.Control control)throws Exception{return fetchSelected(origin,metadata,sample,true,control);}
 byte[] fetchEditionPair(ServerOrigin origin,JSONObject metadata,int section,String hebrew,String english,OwnerFetch.Control control)throws Exception {
  if(metadata.optBoolean("public"))return fetchPublic(origin,metadata,section,hebrew,english,control);
  String ref=metadata.getJSONArray("sections").getJSONObject(section).getString("ref");
  String title=metadata.getString("title");
  if(hebrew.isEmpty()){
   JSONObject pointed=checked(LibraryBridge.pointed(metadata.toString(),section));
   if(!pointed.isNull("key")){
    String key=pointed.getString("key");
    if(sectionIndex(editionByKey(title,key,"he"),ref)>=0)hebrew=key;
   }
  }
  if(hebrew.isEmpty()&&english.isEmpty())return fetch(origin,metadata,section,control);
  JSONObject pair=new JSONObject().put("format","edition-pair").put("ref",ref).put("book",title).put("section",section);
  byte[] defaults=null;
  for(String slot:new String[]{"he","en"}) {
   String selected=slot.equals("he")?hebrew:english;
   byte[] packet;
   if(selected.isEmpty()) {
    if(defaults==null)defaults=fetch(origin,metadata,section,control);
    packet=defaults;
   } else {
    JSONObject chosen=editionByKey(title,selected,slot);
    int index=sectionIndex(chosen,ref);
    if(index<0)continue;
    packet=fetch(origin,chosen,index,control);
   }
   pair.put(slot,new String(packet,java.nio.charset.StandardCharsets.UTF_8));
  }
  byte[] bytes=pair.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8);
  checked(LibraryBridge.verify(bytes));
  return bytes;
 }
 private byte[] fetchPublic(ServerOrigin origin,JSONObject metadata,int section,String hebrew,String english,
                            OwnerFetch.Control control)throws Exception{
  if(!origin.cacheKey().equals(metadata.getString("origin")))throw new IOException("Public metadata belongs to another server");
  return publicLibrary.passage(origin,metadata,section,hebrew,english,control);
 }

 private JSONObject editionByKey(String title,String key,String slot)throws Exception {
  JSONArray choices=legacyWorks.get(title).getJSONArray("editions");
  for(int i=0;i<choices.length();i++) {
   JSONObject choice=choices.getJSONObject(i);
   if(choice.getString("key").equals(key)&&choice.getString("slot").equals(slot))return edition(title,i);
  }
  throw new IOException("The selected edition is unavailable for this book");
 }

 static int sectionIndex(JSONObject metadata,String ref)throws JSONException {
  JSONArray list=metadata.getJSONArray("sections");
  for(int i=0;i<list.length();i++)if(list.getJSONObject(i).optString("ref").equals(ref))return i;
  return -1;
 }

 byte[] legacy(ServerOrigin origin,JSONObject chapter,OwnerFetch.Control control)throws Exception {
  String file=chapter.getString("file"),digest=chapter.getString("sha256");
  TextCache.Fetch download=()->OwnerFetch.get(origin,file,control);
  TextCache.Verify verify=body->OwnerFetch.verifyDigest(body,digest);
  return verified("chapter-v1\n"+origin.cacheKey()+"\n"+file,download,verify);
 }

 private byte[] verified(String key,TextCache.Fetch download,TextCache.Verify verify)throws Exception {
  if(cache!=null)return cache.get(key,download,verify);
  byte[] data=download.get();
  verify.check(data);
  return data;
 }

 private byte[] fetchSelected(ServerOrigin origin,JSONObject metadata,int section,boolean sample,OwnerFetch.Control control)throws Exception {
  if(control.canceled())throw new IOException("Request canceled");
  String key=metadata.optString("edition_id",legacyWorks.get(metadata.getString("title")).getString("key"));
  if(!key.matches("[a-f0-9]{24}"))throw new IOException("Invalid verified chapter key");
  return verified("packet-v1\n"+origin.cacheKey()+"\n"+key+"\n"+sample+"\n"+section,
   ()->downloadPacket(origin,metadata,section,sample,control),packet->checked(LibraryBridge.verify(packet)));
 }

 private byte[] downloadPacket(ServerOrigin origin,JSONObject metadata,int section,boolean sample,OwnerFetch.Control control)throws Exception{
  JSONObject chosen=metadata.getJSONArray(sample?"samples":"sections").getJSONObject(section);JSONArray versions=chosen.getJSONArray("versions");String[] choices=new String[versions.length()];String heEdition=null;
  for(int i=0;i<choices.length;i++){JSONObject v=metadata.getJSONArray("versions").getJSONObject(versions.getJSONObject(i).getInt("v"));choices[i]=v.optString("request",v.getString("language")+"|"+v.getString("edition"));if(v.getString("slot").equals("he"))heEdition=v.getString("edition");}
  JSONArray requestVersions=chosen.optJSONArray("request_versions");if(requestVersions!=null){choices=new String[requestVersions.length()];for(int i=0;i<choices.length;i++)choices[i]=requestVersions.getString(i);}
  byte[] body=OwnerFetch.text(origin,chosen.optString("request",chosen.getString("ref")),choices,control);
  JSONObject packet=new JSONObject();packet.put("metadata",metadata.toString());packet.put("section",section);packet.put("sample_leaf",sample);packet.put("body",new String(body,"UTF-8"));packet.put("proofs",new JSONArray());
  // Re-serialization changes key order, so read the exact pinned metadata bytes.
  packet.put("metadata",new String(assets.read(metadata.optString("edition_id",legacyWorks.get(metadata.getString("title")).getString("key"))),"UTF-8"));
  JSONObject verified=checked(LibraryBridge.verify(packet.toString().getBytes("UTF-8")));
  JSONArray responses=new JSONArray();JSONObject allProofs=metadata.optJSONObject("proofs");JSONObject existing=heEdition==null||allProofs==null?null:allProofs.optJSONObject(heEdition);
  if(existing!=null){JSONArray verses=verified.getJSONArray("verses"),batch=new JSONArray();
   for(int n=0;n<verses.length();n++){String ref=verses.getJSONObject(n).getString("reference");if(chosen.has("proof_ref"))ref=chosen.getString("proof_ref")+ref.substring(chosen.getString("ref").length());if(existing.has(ref))batch.put(ref);if(batch.length()==32||batch.toString().length()>1000||n==verses.length()-1){if(batch.length()>0){
     if(control.canceled())throw new IOException("Request canceled");
     try{responses.put(new String(OwnerFetch.proofs(origin,metadata.getString("title"),heEdition,batch.toString(),control),"UTF-8"));}catch(OwnerFetch.MissingProof absent){/* Existing text remains; absent cells stay blank. */}
     batch=new JSONArray();
   }}}
  }
  packet.put("proofs",responses);return packet.toString().getBytes("UTF-8");
 }
}
