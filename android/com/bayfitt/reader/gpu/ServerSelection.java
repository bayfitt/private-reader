package com.bayfitt.reader.gpu;

import java.io.IOException;

/** Only server-specific preferences; reader and print preferences are independent. */
public final class ServerSelection {
    public interface Store {String get(String key,String fallback);void save(String address,String name,boolean custom);}
    private final Store store;
    private ServerOrigin custom;
    private String name="";
    private boolean selectedCustom;
    private String restoreError;
    public ServerSelection(Store store){
        this.store=store;String address=store.get("address","");name=store.get("name","");
        selectedCustom=store.get("selected","default").equals("custom");
        if(!address.isEmpty())try{custom=ServerOrigin.parse(address);}catch(IOException e){restoreError="Saved custom server address is invalid. Edit it or explicitly choose Paired server.";}
        if(selectedCustom&&custom==null)restoreError="Saved custom server is unavailable. Edit it or explicitly choose Paired server.";
    }
    public ServerOrigin selected()throws IOException{if(selectedCustom&&custom==null)throw new IOException(restoreError);return selectedCustom?custom:ServerOrigin.DEFAULT;}
    public boolean isCustom(){return selectedCustom;}
    public boolean hasCustom(){return custom!=null;}
    public String customAddress(){return custom==null?store.get("address",""):custom.address;}
    public String customName(){return name;}
    public String customLabel(){return !name.isEmpty()?name:custom!=null?custom.hostLabel:"Saved custom server (edit required)";}
    public String selectedLabel(){return selectedCustom?customLabel():"Paired server";}
    public void chooseDefault(){selectedCustom=false;persist();}
    public void chooseCustom()throws IOException{if(custom==null)throw new IOException("Configure and verify a custom server first");selectedCustom=true;persist();}
    // Caller must perform official catalog/source verification before committing a candidate.
    public void acceptVerified(ServerOrigin origin,String label){custom=origin;name=cleanName(label);selectedCustom=true;restoreError=null;persist();}
    private static String cleanName(String value){if(value==null)return "";String n=value.trim().replaceAll("[\\p{Cntrl}]","");return n.substring(0,Math.min(60,n.length()));}
    private void persist(){store.save(customAddress(),name,selectedCustom);}
}
