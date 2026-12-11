package com.bayfitt.reader.gpu;
/** Read-only HTTPS probe using the APK's exact transport and default/normalized custom origin. */
public final class ServerLiveProbe {
 public static void main(String[] args)throws Exception{
  ServerOrigin custom=ServerOrigin.parse(ServerOrigin.DEFAULT.address.toUpperCase(java.util.Locale.ROOT)+"/");
  if(!custom.equals(ServerOrigin.DEFAULT))throw new AssertionError("Custom normalization changed compiled owner");
  long start=System.nanoTime();byte[] first=OwnerFetch.get(ServerOrigin.DEFAULT,args[0],new RequestScope().begin(ServerOrigin.DEFAULT));OwnerFetch.verifyDigest(first,args[1]);double defaultMs=(System.nanoTime()-start)/1e6;
  start=System.nanoTime();byte[] second=OwnerFetch.get(custom,args[0],new RequestScope().begin(custom));OwnerFetch.verifyDigest(second,args[1]);double customMs=(System.nanoTime()-start)/1e6;
  if(!java.util.Arrays.equals(first,second))throw new AssertionError("Origin probe returned different source");
  System.out.println("{\"status\":\"passed\",\"compiled_default_HTTPS\":true,\"normalized_custom_same_owner_HTTPS\":true,\"compiled_chapter_digest\":true,\"same_bytes\":true,\"bytes\":"+first.length+",\"default_host_request_ms\":"+defaultMs+",\"custom_host_request_ms\":"+customMs+",\"timing_scope\":\"host JVM network probe only, not device timing\",\"TLS\":\"platform default trust and hostname verification\",\"redirects\":false,\"independent_replica_available\":false}");
 }
}
