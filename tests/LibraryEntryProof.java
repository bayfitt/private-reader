package com.bayfitt.reader.gpu;
import org.json.*;
import java.nio.file.*;
import java.util.*;
/** Bounded live reads through the same repository/transport/JNI as Library taps. */
public final class LibraryEntryProof {
 static int assertions;
 static void check(boolean ok,String message){assertions++;if(!ok)throw new AssertionError(message);}
 public static void main(String[] args)throws Exception{
  long began=System.nanoTime();Path project=Paths.get(args[0]),out=project.resolve("out/full-library");System.load(Paths.get(args[1]).toAbsolutePath().toString());
  LibraryRepository repo=new LibraryRepository(key->Files.readAllBytes(project.resolve("assets/library/"+key+".json")));
  RequestScope scope=new RequestScope();RequestScope.Ticket ticket=scope.begin(ServerOrigin.DEFAULT);
  JSONObject catalog=repo.catalog(ticket.origin,ticket);check(catalog.getJSONArray("books").length()==repo.works.size(),"Whole server catalog coverage");
  byte[] badCatalog=Files.readAllBytes(out.resolve("fixtures/library-data.js"));badCatalog[10]^=1;check(LibraryBridge.catalog(badCatalog).contains("digest mismatch"),"Catalog mutation accepted");
  String[] titles={"Exodus","Mishnah Berakhot","Berakhot","Rashi on Genesis","Siddur Ashkenaz","A Jewish Critique of the Philosophy of Martin Buber","Yad Ramah on Bava Batra","Drashot Maharal","Penei David","Nefesh David on Zohar","Care of the Critically Ill","Otzar Midrashim"};
  JSONArray runs=new JSONArray();int caseNo=0;
  for(String title:titles){long start=System.nanoTime();JSONObject m=repo.metadata(title);check(m.getJSONArray("sections").length()>0,"No sections: "+title);int selected=0;if(title.equals("Care of the Critically Ill")||title.equals("Otzar Midrashim")){JSONArray issues=new JSONObject(new String(Files.readAllBytes(out.resolve("checkpoints/family-section-audit.json")),"UTF-8")).getJSONArray("issues");String target=null;for(int i=0;i<issues.length();i++)if(issues.getJSONObject(i).getString("work").equals(title)){target=issues.getJSONObject(i).getString("ref");break;}JSONArray sections=m.getJSONArray("sections");for(int i=0;i<sections.length();i++)if(sections.getJSONObject(i).getString("ref").equals(target)){selected=i;break;}}if(title.equals("Drashot Maharal")||title.equals("Penei David")){JSONArray ss=m.getJSONArray("sections");for(int n=0;n<ss.length();n++)if(ss.getJSONObject(n).has("label")){selected=n;break;}}byte[] packet=repo.fetch(ticket.origin,m,selected,ticket);JSONObject result=LibraryRepository.checked(LibraryBridge.verify(packet));JSONArray verses=result.getJSONArray("verses");check(verses.length()>0,"No source rows");
   Path directory=out.resolve("entry-"+(++caseNo));Files.createDirectories(directory);Files.write(directory.resolve("packet.json"),packet);Files.write(directory.resolve("verses.json"),verses.toString().getBytes("UTF-8"));
   int hebrew=0,english=0,latin=0;for(int n=0;n<verses.length();n++){JSONObject v=verses.getJSONObject(n);if(!v.getString("hebrew").isEmpty())hebrew++;if(!v.isNull("english"))english++;if(!v.getString("plain").isEmpty())latin++;}
   if(title.equals("Rashi on Genesis"))check(latin==0,"Unexpected new transliteration");
   if(title.equals("Yad Ramah on Bava Batra"))check(english==0&&hebrew>0,"Missing-language source fallback");
   if(title.equals("Berakhot")){check(m.getJSONArray("sections").getJSONObject(1).getString("ref").equals("Berakhot 2b"),"Daf/amud order");byte[] next=repo.fetch(ticket.origin,m,1,ticket);LibraryRepository.checked(LibraryBridge.verify(next));Files.write(directory.resolve("next-packet.json"),next);}
   JSONObject altered=new JSONObject(new String(packet,"UTF-8"));JSONObject body=new JSONObject(altered.getString("body"));JSONArray texts=body.getJSONArray("versions");JSONObject source=texts.getJSONObject(0);source.put("text",new JSONArray().put("changed source"));altered.put("body",body.toString());check(LibraryBridge.verify(altered.toString().getBytes("UTF-8")).contains("digest mismatch"),"Source mutation accepted");
   altered=new JSONObject(new String(packet,"UTF-8"));altered.put("section",m.getJSONArray("sections").length());check(LibraryBridge.verify(altered.toString().getBytes("UTF-8")).contains("outside verified"),"Invalid address accepted");
   JSONArray proofs=new JSONObject(new String(packet,"UTF-8")).getJSONArray("proofs");if(proofs.length()>0){altered=new JSONObject(new String(packet,"UTF-8"));JSONObject proof=new JSONObject(proofs.getString(0));JSONObject records=proof.getJSONObject("records");Iterator<String> keys=records.keys();if(keys.hasNext()){String k=keys.next();records.getJSONObject(k).put("l",new JSONArray().put("invented"));altered.getJSONArray("proofs").put(0,proof.toString());check(LibraryBridge.verify(altered.toString().getBytes("UTF-8")).contains("digest mismatch"),"Word proof mutation accepted");}}
   runs.put(new JSONObject().put("work",title).put("section",m.getJSONArray("sections").getJSONObject(selected).getString("ref")).put("rows",verses.length()).put("Hebrew_rows",hebrew).put("translation_rows",english).put("existing_transliteration_rows",latin).put("packet_bytes",packet.length).put("host_live_fetch_and_validate_seconds",(System.nanoTime()-start)/1e9).put("directory",directory.getFileName().toString()));
  }
  // Actual asynchronous generation guard, including a queued UI publication.
  RequestScope.Ticket old=scope.begin(ServerOrigin.DEFAULT),now=scope.begin(ServerOrigin.parse("https://replica.invalid:443"));final boolean[] published={false};check(!scope.publish(old,()->published[0]=true)&&!published[0],"Stale origin published");check(scope.publish(now,()->published[0]=true),"Current origin refused");scope.cancel();check(now.canceled(),"Cancellation did not propagate");
  JSONObject receipt=new JSONObject().put("entry","production LibraryRepository + OwnerFetch + LibraryBridge JNI").put("catalog_works",repo.works.size()).put("assertions",assertions).put("runs",runs).put("host_total_seconds",(System.nanoTime()-began)/1e9).put("Android_UI_executed",false).put("writes_or_generation",false);
  Files.write(out.resolve("library-entry-verification.json"),receipt.toString(2).getBytes("UTF-8"));System.out.println(receipt.toString(2));
 }
}
