package com.bayfitt.reader.gpu;
import java.io.*;
import java.net.*;
import java.security.MessageDigest;
import java.util.Locale;
/** Shared by the Android entry point and host HTTPS tests. */
public final class OwnerFetch {
    public static final String ORIGIN="https://private-reader.invalid:443";
    public interface Control {boolean canceled();void opened(HttpURLConnection c);}
    interface DefaultAccess {
        HttpURLConnection open(ServerOrigin origin,URL url,String accept,Control control)throws IOException;
    }
    private static volatile DefaultAccess defaultAccess;
    static void setDefaultAccess(DefaultAccess access){defaultAccess=access;}
    public static byte[] get(String file,Control control)throws IOException{
        return get(ServerOrigin.DEFAULT,file,control);
    }
    public static byte[] get(ServerOrigin origin,String file,Control control)throws IOException{
        return get(origin,file,control,null);
    }
    interface Connections {HttpURLConnection open(URL url)throws IOException;}
    static final class MissingProof extends IOException {MissingProof(){super("Existing source proof absent");}}
    static final class MissingPublicCatalog extends IOException {MissingPublicCatalog(){super("Public reader catalog unavailable");}}
    static final class ApprovalRequired extends IOException {
        final String deviceId;
        ApprovalRequired(String deviceId){super("Ask the library owner to approve this device.");this.deviceId=deviceId;}
    }
    private static boolean isPublicObject(String path){
        return path.matches("/api/(catalog\\.json|(catalog|passages)/[0-9a-f]{32}\\.json)");
    }
    static byte[] publicObject(ServerOrigin origin,String path,boolean rootProbe,Control control)throws IOException{
        if(!isPublicObject(path))throw new IOException("Invalid public reader API path");
        return structured(origin,path,false,rootProbe,control,null);
    }
    private static String component(String s)throws IOException{
        if(s==null||s.length()<1||s.length()>2048||s.indexOf('\\')>=0||s.chars().anyMatch(c->c<32||c==127))throw new IOException("Invalid structured API argument");
        return java.net.URLEncoder.encode(s,"UTF-8").replace("+","%20");
    }
    static byte[] library(ServerOrigin origin,Control control)throws IOException{return structured(origin,"/library-data.js",true,false,control,null);}
    static byte[] text(ServerOrigin origin,String ref,String[] versions,Control control)throws IOException{
        if(ref.indexOf('/')>=0||ref.length()>360||versions.length<1||versions.length>2)throw new IOException("Reference cannot be addressed by this server gateway");
        String path="/api/v3/texts/"+component(ref.replace(' ','_'))+"?fill_in_missing_segments=0";
        for(String v:versions)path+="&version="+component(v);
        return structured(origin,path,false,false,control,null);
    }
    static byte[] related(ServerOrigin origin,String ref,Control control)throws IOException {if(ref.indexOf('/')>=0||ref.length()>360)throw new IOException("Invalid linked-source reference");return structured(origin,"/api/related/"+component(ref.replace(' ','_')),false,false,control,null);}
    static byte[] proofs(ServerOrigin origin,String book,String edition,String refs,Control control)throws IOException{
        return structured(origin,"/api/private-reader/word-pairs?book="+component(book)+"&edition="+component(edition)+"&refs="+component(refs),false,true,control,null);
    }
    static byte[] structured(ServerOrigin origin,String path,boolean catalog,boolean optional,Control control,Connections connections)throws IOException{
        if(origin==null)throw new IOException("No server selected");
        boolean publicObject=isPublicObject(path);
        if(!(publicObject||path.equals("/library-data.js")||path.startsWith("/api/v3/texts/")||path.startsWith("/api/related/")||path.startsWith("/api/private-reader/word-pairs?"))||path.indexOf('#')>=0||path.indexOf('\\')>=0||path.length()>16384)throw new IOException("Invalid reader API path");
        if(control.canceled())throw new IOException("Request canceled");
        HttpURLConnection c=openGet(origin,path,catalog?"application/javascript":"application/json",control,connections);
        int limit=publicObject?960000:catalog?3000000:12000000;
        try{
            int code=c.getResponseCode();if(control.canceled())throw new IOException("Request canceled");
            if(optional&&publicObject&&(code==404||code==403))throw new MissingPublicCatalog();
            if(optional&&!publicObject&&(code==404||code==503))throw new MissingProof();
            if(code!=200)throw new IOException("Selected server does not provide this library section (HTTP "+code+"). No redirect or fallback was used.");
            String kind=c.getHeaderField("Content-Type");kind=kind==null?"":kind.toLowerCase(Locale.ROOT).split(";",2)[0].trim();
            if(!(catalog?kind.equals("application/javascript"):kind.equals("application/json")))throw new IOException("Unsupported structured reader API content type");
            long length=c.getContentLengthLong();if(length>limit)throw new IOException("Reader API response too large; choose a smaller section");
            ByteArrayOutputStream out=new ByteArrayOutputStream();try(InputStream in=c.getInputStream()){byte[] b=new byte[8192];int n;while((n=in.read(b))!=-1){if(control.canceled())throw new IOException("Request canceled");if(out.size()+n>limit)throw new IOException("Reader API response too large");out.write(b,0,n);}}
            if(control.canceled())throw new IOException("Request canceled");if(length>=0&&out.size()!=length)throw new IOException("Truncated reader API response");return out.toByteArray();
        }finally{c.disconnect();}
    }
    static byte[] get(ServerOrigin origin,String file,Control control,Connections connections)throws IOException{
        if(origin==null)throw new IOException("No server selected");
        if(file==null||!file.matches("[a-f0-9]{64}\\.json"))throw new IOException("Invalid compiled chapter path");
        if(control.canceled())throw new IOException("Request canceled");
        HttpURLConnection c=openGet(origin,"/static/js/font-cantillation-data/"+file,"application/json",control,connections);
        try{
            int code=c.getResponseCode();if(control.canceled())throw new IOException("Request canceled");
            if(code!=200)throw new IOException("Server does not provide the supported reader catalog (HTTP "+code+"). Redirects are not followed. Use a compatible Private Reader replica, not the stock Sefaria API.");
            String type=c.getHeaderField("Content-Type");if(type==null||!type.toLowerCase(Locale.ROOT).split(";",2)[0].trim().equals("application/json"))throw new IOException("Unsupported reader API: expected verified chapter JSON. Stock Sefaria API servers are not compatible.");
            if(c.getContentLengthLong()>1500000)throw new IOException("Chapter response too large");
            ByteArrayOutputStream out=new ByteArrayOutputStream();try(InputStream in=c.getInputStream()){byte[] buffer=new byte[8192];int n;while((n=in.read(buffer))!=-1){if(out.size()+n>1500000)throw new IOException("Chapter response too large");if(control.canceled())throw new IOException("Request canceled");out.write(buffer,0,n);}}
            if(control.canceled())throw new IOException("Request canceled");return out.toByteArray();
        }finally{c.disconnect();}
    }
    private static HttpURLConnection openGet(ServerOrigin origin,String path,String accept,Control control,Connections connections)throws IOException{
        URL url=new URL(origin.address+path);
        DefaultAccess access=defaultAccess;
        if(connections==null&&origin.equals(ServerOrigin.DEFAULT)){
            if(access==null)throw new IOException("The built-in library connection is unavailable");
            return access.open(origin,url,accept,control);
        }
        HttpURLConnection connection=connections==null?(HttpURLConnection)url.openConnection():connections.open(url);
        try{
            prepare(connection,"GET",accept,control);
            return connection;
        }catch(IOException|RuntimeException e){
            connection.disconnect();
            throw e;
        }
    }
    static void prepare(HttpURLConnection connection,String method,String accept,Control control)throws IOException{
        control.opened(connection);
        if(control.canceled())throw new IOException("Request canceled");
        connection.setInstanceFollowRedirects(false);
        connection.setRequestMethod(method);
        connection.setConnectTimeout(12000);
        connection.setReadTimeout(20000);
        connection.setUseCaches(false);
        connection.setRequestProperty("Accept",accept);
    }
    public static void verifyDigest(byte[] body,String expected)throws IOException{
        try{StringBuilder sum=new StringBuilder();for(byte b:MessageDigest.getInstance("SHA-256").digest(body))sum.append(String.format(Locale.ROOT,"%02x",b&255));
            if(!sum.toString().equals(expected))throw new IOException("Unsupported reader catalog: chapter digest mismatch; no source text accepted. A compatible replica must serve this build's verified catalog.");
        }catch(java.security.NoSuchAlgorithmException e){throw new IOException("SHA-256 unavailable",e);}
    }
    public static void main(String[] args)throws Exception{
        if(args.length!=3)throw new IllegalArgumentException("file expected-sha256 https-origin");
        ServerOrigin origin=ServerOrigin.parse(args[2]);long start=System.nanoTime();
        byte[] body=get(origin,args[0],new Control(){public boolean canceled(){return false;}public void opened(HttpURLConnection c){}});
        double ms=(System.nanoTime()-start)/1e6;StringBuilder sum=new StringBuilder();for(byte b:MessageDigest.getInstance("SHA-256").digest(body))sum.append(String.format("%02x",b&255));
        if(!sum.toString().equals(args[1]))throw new IOException("Body digest mismatch");
        boolean invalidRejected=false;try{get("../not-a-chapter",new Control(){public boolean canceled(){return false;}public void opened(HttpURLConnection c){throw new AssertionError("Invalid path reached network");}});}catch(IOException expected){invalidRejected=true;}
        if(!invalidRejected)throw new AssertionError("Invalid path accepted");
        System.out.println("{\"status\":200,\"bytes\":"+body.length+",\"sha256\":\""+sum+"\",\"host_request_to_body_ms\":"+ms+",\"invalid_path_rejected\":true,\"tls\":\"JVM defaults; no override\",\"redirects\":\"disabled\",\"client\":\"same OwnerFetch class as APK\"}");
    }
}
