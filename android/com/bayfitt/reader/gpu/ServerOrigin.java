package com.bayfitt.reader.gpu;

import java.io.IOException;
import java.net.*;
import java.util.Locale;

/** Immutable HTTPS origin. Never accepts credentials, paths or implicit ports. */
public final class ServerOrigin {
    public static final ServerOrigin DEFAULT=compiledDefault();
    public final String address;
    public final String hostLabel;
    private final String cacheNamespace;
    private ServerOrigin(String address,String hostLabel){this(address,hostLabel,address);}
    private ServerOrigin(String address,String hostLabel,String cacheNamespace){
        this.address=address;this.hostLabel=hostLabel;this.cacheNamespace=cacheNamespace;
    }
    private static ServerOrigin compiledDefault(){try{return parse(OwnerFetch.ORIGIN);}catch(IOException e){throw new ExceptionInInitializerError(e);}}
    String cacheKey(){return cacheNamespace;}
    boolean isDefaultSelection(){return this==DEFAULT;}
    boolean usesPrivateWire(){return isDefaultSelection()||cacheNamespace.startsWith("wire:");}
    static ServerOrigin paired(String hubId){
        if(hubId.isEmpty())return DEFAULT;
        if(!hubId.matches("[0-9a-f]{64}"))throw new IllegalArgumentException("Invalid hub identity");
        return new ServerOrigin(DEFAULT.address,"Private hub","wire:"+hubId);
    }
    public static ServerOrigin parse(String input)throws IOException{
        if(input==null)throw invalid();
        for(int i=0;i<input.length();i++)if(Character.isISOControl(input.charAt(i)))throw invalid();
        String text=input.trim();
        if(text.isEmpty()||text.length()>2048||text.indexOf('\\')>=0)throw invalid();
        for(int i=0;i<text.length();i++)if(Character.isWhitespace(text.charAt(i))||Character.isISOControl(text.charAt(i)))throw invalid();
        try{
            URI u=new URI(text);
            if(!"https".equalsIgnoreCase(u.getScheme())||u.isOpaque()||u.getRawUserInfo()!=null||u.getRawQuery()!=null||u.getRawFragment()!=null)throw invalid();
            if(u.getRawPath()!=null&&!u.getRawPath().isEmpty()&&!u.getRawPath().equals("/"))throw invalid();
            String authority=u.getRawAuthority();if(authority==null||authority.indexOf('@')>=0||authority.indexOf('%')>=0)throw invalid();
            // URI's strict ASCII host parser prevents Unicode/confusable authorities and invalid IP literals.
            String host=u.getHost();int port=u.getPort();if(host==null||port<1||port>65535)throw invalid();
            host=host.toLowerCase(Locale.ROOT);
            if(host.endsWith("."))host=host.substring(0,host.length()-1);
            if(host.isEmpty()||host.equals("[]"))throw invalid();
            String normalized="https://"+host+":"+port;
            return new ServerOrigin(normalized,host+":"+port);
        }catch(URISyntaxException|IllegalArgumentException e){throw invalid();}
    }
    private static IOException invalid(){return new IOException("Enter an HTTPS origin with an explicit port, for example https://reader.example:443. No credentials, path, query or fragment.");}
    @Override public boolean equals(Object other){return other instanceof ServerOrigin&&address.equals(((ServerOrigin)other).address)&&cacheNamespace.equals(((ServerOrigin)other).cacheNamespace);}
    @Override public int hashCode(){return 31*address.hashCode()+cacheNamespace.hashCode();}
}
