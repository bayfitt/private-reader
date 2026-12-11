package com.bayfitt.reader.gpu;
/** Pure native validation shared by the reader, print bridge and host entry proof. */
final class LibraryBridge {
 static native String pointed(String metadata,int section);
 static native String pins();
 static native String links(String reference,byte[] body);
 static native String catalog(byte[] body);
 static native String metadata(byte[] body);
 static native String verify(byte[] packet);
}
