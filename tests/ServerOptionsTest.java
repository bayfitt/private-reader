package com.bayfitt.reader.gpu;

import java.io.*;
import java.net.*;
import java.nio.file.*;
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;

/** Deterministic tests of the production URL policy, preference model, transport and request gate.
 * The injected connection is package-private and never used by the APK entry points. */
public final class ServerOptionsTest {
 static int assertions;static final List<String> cases=new ArrayList<>();
 interface Checked {void run()throws Exception;}
 static void check(boolean b,String why){assertions++;if(!b)throw new AssertionError(why);}
 static void rejects(Checked c,String why)throws Exception{try{c.run();throw new AssertionError("Accepted "+why);}catch(IOException expected){assertions++;}}
 static void test(String name,Checked c)throws Exception{c.run();cases.add(name);}
 static final class Connection extends HttpURLConnection {
  int code=200;String type="application/json; charset=UTF-8";byte[] body="{}".getBytes("UTF-8");long length=-1;boolean disconnected;int reads;
  CountDownLatch entered,release;boolean blocking;
  Connection(URL url)throws Exception{super(url);}
  public void connect(){}public boolean usingProxy(){return false;}public void disconnect(){disconnected=true;if(release!=null)release.countDown();}
  public int getResponseCode(){return code;}public String getHeaderField(String name){return type;}public long getContentLengthLong(){return length;}
  public InputStream getInputStream(){reads++;if(blocking)return new InputStream(){public int read(){return -1;}public int read(byte[] b,int off,int len)throws IOException{entered.countDown();try{if(!release.await(3,TimeUnit.SECONDS))throw new IOException("Test timed out");}catch(InterruptedException e){throw new IOException(e);}if(disconnected)throw new IOException("Disconnected");return -1;}};return new ByteArrayInputStream(body);}
 }
 static OwnerFetch.Control control(){return new OwnerFetch.Control(){public boolean canceled(){return false;}public void opened(HttpURLConnection c){}};}
 static String file="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.json";
 interface MockConnection { HttpURLConnection open(URL url) throws IOException; }
 interface GetOnly extends OwnerFetch.DefaultAccess {
  default byte[] postPrint(ServerOrigin origin,byte[] json,OwnerFetch.Control control){
   throw new AssertionError("A library GET unexpectedly submitted a print job");
  }
 }
 static void mock(MockConnection fake) {
  OwnerFetch.setDefaultAccess((GetOnly)(origin,url,accept,control)-> {
   HttpURLConnection conn=fake.open(url);
   try{ OwnerFetch.prepare(conn,"GET",accept,control); return conn; }
   catch(IOException|RuntimeException e){conn.disconnect(); throw e;}
  });
 }
 static byte[] get(ServerOrigin origin,String name,OwnerFetch.Control control,MockConnection fake)throws IOException {
  mock(fake);
  return OwnerFetch.get(origin,name,control);
 }
 static byte[] structured(ServerOrigin origin,String path,boolean catalog,boolean optional,OwnerFetch.Control control,MockConnection fake)throws IOException {
  mock(fake);
  return OwnerFetch.structured(origin,path,catalog,optional,control);
 }
 public static void main(String[] args)throws Exception{
  test("only_signed_hub_access",()->{
   rejects(()->get(ServerOrigin.parse("https://untrusted.example:443"),file,control(),url->{throw new AssertionError("unexpected direct request");}),"custom HTTPS transport");
   ServerOrigin a=ServerOrigin.paired(file.substring(0,64));
   check(a.usesPrivateWire() && !a.cacheKey().equals(ServerOrigin.DEFAULT.cacheKey()),"hub namespace");
  });
  test("origin_normalization",()->{String[][] pairs={{"  HTTPS://Reader.Example:00443/  ","https://reader.example:443"},{"https://reader.example.:15543","https://reader.example:15543"},{"https://127.0.0.1:8443/","https://127.0.0.1:8443"},{"https://[::1]:443/","https://[::1]:443"},{"https://reader.example:65535","https://reader.example:65535"}};for(String[] p:pairs)check(ServerOrigin.parse(p[0]).address.equals(p[1]),"canonical origin");});
  test("invalid_and_secret_URLs_rejected",()->{String[] bad={"","reader.example:443","https://reader.example","http://reader.example:443","ftp://reader.example:443","https:reader.example:443","https://reader.example:0","https://reader.example:65536","https://reader.example:-1","https://reader.example:abc","https://user:pass@reader.example:443","https://user@reader.example:443","https://reader.example:443?key=secret","https://reader.example:443?","https://reader.example:443#secret","https://reader.example:443#","https://reader.example:443/api","https://reader.example:443//","https://reader.example:443/%2f","https://reader.example:443\\foo","https://reader.example:443\r\nHost:x","\nhttps://reader.example:443","https://reader example:443","https://reader%2eexample:443","https://[fe80::1%25eth0]:443","https://:443","https://reader_example:443","https://例.example:443","https://[::1]:","https://reader.example:443:5"};for(String input:bad)rejects(()->ServerOrigin.parse(input),"invalid origin");rejects(()->ServerOrigin.parse(null),"null origin");});
  test("production_transport_route_and_security_options",()->{ServerOrigin o=ServerOrigin.paired(file.substring(0,64));Connection c=new Connection(new URL(o.address));AtomicInteger opened=new AtomicInteger();byte[] result=get(o,file,control(),url->{check(url.toString().equals(o.address+"/static/js/font-cantillation-data/"+file),"official API exact path");opened.incrementAndGet();return c;});check(Arrays.equals(result,c.body),"complete response");check(opened.get()==1&&c.disconnected,"one connection, closed");check(!c.getInstanceFollowRedirects()&&!c.getUseCaches(),"redirects/cache disabled");check(c.getConnectTimeout()==12000&&c.getReadTimeout()==20000,"bounded timeouts");check(c.getRequestProperty("Accept").equals("application/json"),"JSON requested");});
  test("unsupported_catalog_and_redirects_fail_closed",()->{for(int code:new int[]{301,302,303,307,308,401,404,500}){Connection c=new Connection(new URL("https://replica.example:443"));c.code=code;AtomicInteger connections=new AtomicInteger();rejects(()->get(ServerOrigin.DEFAULT,file,control(),url->{connections.incrementAndGet();return c;}),"HTTP unsupported");check(connections.get()==1&&c.reads==0&&c.disconnected,"no redirects/fallback/body");}for(String type:new String[]{null,"text/html","application/jsonp","text/plain;application/json"}){Connection c=new Connection(new URL("https://replica.example:443"));c.type=type;rejects(()->get(ServerOrigin.DEFAULT,file,control(),url->c),"unsupported content");}});
  test("path_and_body_bounds",()->{AtomicInteger opened=new AtomicInteger();for(String invalid:new String[]{"../chapter",file+"?x=1","ABC.json","/"+file})rejects(()->get(ServerOrigin.DEFAULT,invalid,control(),url->{opened.incrementAndGet();throw new AssertionError();}),"invalid chapter path");check(opened.get()==0,"bad path never opens network");Connection c=new Connection(new URL("https://replica.example:443"));c.length=1500001;rejects(()->get(ServerOrigin.DEFAULT,file,control(),url->c),"declared too large");c.length=-1;c.body=new byte[1500001];rejects(()->get(ServerOrigin.DEFAULT,file,control(),url->c),"stream too large");});
  test("chapter_digest_verification",()->{byte[] body=Files.readAllBytes(Paths.get(args[0]));OwnerFetch.verifyDigest(body,args[1]);assertions++;byte[] changed=body.clone();changed[0]^=1;rejects(()->OwnerFetch.verifyDigest(changed,args[1]),"tampered chapter");rejects(()->OwnerFetch.verifyDigest("{}".getBytes("UTF-8"),args[1]),"stock/different catalog JSON");});
  test("canceled_before_open_and_late_connection",()->{RequestScope gate=new RequestScope();RequestScope.Ticket old=gate.begin(ServerOrigin.DEFAULT);gate.begin(ServerOrigin.parse("https://replica.example:443"));AtomicInteger opens=new AtomicInteger();rejects(()->get(old.origin,file,old,url->{opens.incrementAndGet();throw new AssertionError();}),"canceled before network");check(opens.get()==0,"no network if already superseded");Connection c=new Connection(new URL("https://replica.example:443"));old.opened(c);check(c.disconnected,"late connection closed");check(!gate.publish(old,()->{throw new AssertionError("stale publication");}),"old origin result rejected");});
  test("switch_disconnects_blocked_fetch_and_rejects_response",()->{RequestScope gate=new RequestScope();RequestScope.Ticket old=gate.begin(ServerOrigin.DEFAULT);Connection c=new Connection(new URL("https://replica.example:443"));c.blocking=true;c.entered=new CountDownLatch(1);c.release=new CountDownLatch(1);AtomicBoolean failed=new AtomicBoolean();Thread t=new Thread(()->{try{get(old.origin,file,old,url->c);}catch(IOException expected){failed.set(true);}});t.start();check(c.entered.await(2,TimeUnit.SECONDS),"blocked fetch entered");RequestScope.Ticket current=gate.begin(ServerOrigin.parse("https://replica.example:443"));t.join(2000);check(!t.isAlive()&&failed.get()&&c.disconnected,"canceled I/O released");check(!gate.publish(old,()->{throw new AssertionError("old response published");}),"late response rejected");AtomicInteger commits=new AtomicInteger();check(gate.publish(current,()->commits.incrementAndGet())&&commits.get()==1,"new origin can publish");old.finished();Connection next=new Connection(new URL("https://replica.example:443"));current.opened(next);gate.cancel();check(next.disconnected&&!gate.isCurrent(current),"old cleanup cannot clear new cancellation handle");});
  test("rapid_same_and_different_origin_generations",()->{RequestScope gate=new RequestScope();ArrayList<RequestScope.Ticket> tickets=new ArrayList<>();for(int n=0;n<100;n++)tickets.add(gate.begin(n%2==0?ServerOrigin.DEFAULT:ServerOrigin.parse("https://replica.example:443")));AtomicInteger commits=new AtomicInteger();for(RequestScope.Ticket t:tickets)gate.publish(t,()->commits.incrementAndGet());check(commits.get()==1,"only newest generation can publish");gate.cancel();check(!gate.publish(tickets.get(99),()->commits.incrementAndGet()),"destroy/cancel invalidates newest");});
  test("captured_print_origin_stays_independent_of_reader_switch",()->{RequestScope reader=new RequestScope();ServerOrigin captured=reader.begin(ServerOrigin.DEFAULT).origin;reader.begin(ServerOrigin.parse("https://replica.example:443"));for(int i=0;i<2;i++){Connection c=new Connection(new URL("https://replica.example:443"));get(captured,file,control(),url->{check(url.toString().startsWith(ServerOrigin.DEFAULT.address+"/"),"every print chapter uses captured source");return c;});}});
  System.out.println("{\"status\":\"passed\",\"test_groups\":"+cases.size()+",\"assertions\":"+assertions+",\"cases\":[\""+String.join("\",\"",cases)+"\"],\"scope\":\"host production Java components with deterministic connection injection; not Android UI runtime\"}");
 }
}
