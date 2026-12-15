package com.bayfitt.reader.gpu;
import java.io.*;import java.net.*;import java.util.concurrent.atomic.*;
public final class LibraryTransportTest {
 static int checks;static void check(boolean b){checks++;if(!b)throw new AssertionError("Structured transport assertion "+checks);}
 interface Checked {void run()throws Exception;}
 static void rejects(Checked f)throws Exception{try{f.run();throw new AssertionError("Invalid response accepted");}catch(IOException expected){checks++;}}
 public static void main(String[] args)throws Exception{
  OwnerFetch.Control control=ServerOptionsTest.control();String path="/api/v3/texts/Berakhot_2a?version=hebrew";
  ServerOptionsTest.Connection c=new ServerOptionsTest.Connection(new URL("https://replica.invalid:443"));byte[] data=ServerOptionsTest.structured(ServerOrigin.DEFAULT,path,false,false,control,url->c);check(data.length==2&&c.disconnected&&!c.getInstanceFollowRedirects()&&!c.getUseCaches());
  for(int code:new int[]{301,302,307,308,404,500}){ServerOptionsTest.Connection x=new ServerOptionsTest.Connection(c.getURL());x.code=code;rejects(()->ServerOptionsTest.structured(ServerOrigin.DEFAULT,path,false,false,control,url->x));check(x.reads==0&&x.disconnected);}
  for(String type:new String[]{null,"text/html","application/javascript","application/jsonp"}){ServerOptionsTest.Connection x=new ServerOptionsTest.Connection(c.getURL());x.type=type;rejects(()->ServerOptionsTest.structured(ServerOrigin.DEFAULT,path,false,false,control,url->x));check(x.disconnected);}
  ServerOptionsTest.Connection cut=new ServerOptionsTest.Connection(c.getURL());cut.length=10;rejects(()->ServerOptionsTest.structured(ServerOrigin.DEFAULT,path,false,false,control,url->cut));
  ServerOptionsTest.Connection large=new ServerOptionsTest.Connection(c.getURL());large.length=12000001;rejects(()->ServerOptionsTest.structured(ServerOrigin.DEFAULT,path,false,false,control,url->large));check(large.reads==0);
  RequestScope scope=new RequestScope();RequestScope.Ticket old=scope.begin(ServerOrigin.DEFAULT);scope.begin(ServerOrigin.parse("https://new.invalid:443"));AtomicInteger opened=new AtomicInteger();rejects(()->ServerOptionsTest.structured(old.origin,path,false,false,old,url->{opened.incrementAndGet();return c;}));check(opened.get()==0);
  ServerOptionsTest.Connection late=new ServerOptionsTest.Connection(c.getURL());old.opened(late);check(late.disconnected);check(!scope.publish(old,()->{throw new AssertionError("Stale result");}));
  rejects(()->ServerOptionsTest.structured(ServerOrigin.DEFAULT,"https://public.invalid/api",false,false,control,url->{throw new AssertionError();}));
  rejects(()->OwnerFetch.text(ServerOrigin.DEFAULT,"Book/escape 1",new String[]{"hebrew"},control));
  System.out.println("{\"assertions\":"+checks+",\"redirects_MIME_lengths_limits_cancellation_origin_race\":true,\"transport\":\"production structured OwnerFetch with deterministic connection injection\"}");
 }
}
