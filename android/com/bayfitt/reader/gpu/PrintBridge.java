package com.bayfitt.reader.gpu;
/** All methods run on the print worker, except cancellation. */
final class PrintBridge {
 static native long create(String privateDirectory);
 static native String add(long job,byte[] chapter,String book,int number,int firstVerse,int lastVerse);
 static native String addLibrary(long job,byte[] packet,int firstParagraph,int lastParagraph);
 static native String build(long job,String settings);
 static native String pdf(long job,long snapshot,String pages,String privateFile);
 static native void dropSnapshot(long job,long snapshot);
 static native void cancel(long job);
 static native void reset(long job);
 static native void release(long job);
}
