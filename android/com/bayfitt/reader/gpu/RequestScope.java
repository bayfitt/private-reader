package com.bayfitt.reader.gpu;

import java.net.HttpURLConnection;

/** Generation and origin travel together. A late open/response cannot own a newer request. */
public final class RequestScope {
    static final class Progress {
        final String unit;
        final int done,total;
        final long bytes, expected, network;
        Progress(String unit,int done,int total,long bytes){
            this(unit,done,total,bytes,-1,-1);
        }
        Progress(String unit,int done,int total,long bytes,long expected,long network){
            this.unit=unit;this.done=done;this.total=total;this.bytes=bytes;
            this.expected=expected;this.network=network;
        }
        int percent(long received,long length){
            if(expected>0)return ProgressUnits.percent(bytes+received,expected);
            if(length>0&&total<=1)return ProgressUnits.percent(received,length);
            return ProgressUnits.percent(done,total);
        }
    }
    public final class Ticket implements OwnerFetch.Control {
        public final int generation;
        public final ServerOrigin origin;
        private final boolean prefetch;
        final long startedNanos=System.nanoTime();
        private volatile boolean canceled;
        private volatile HttpURLConnection connection;
        volatile Progress progress=new Progress("requests",0,1,0);
        public void measured(String unit,int done,int total,long bytes){
            if(!canceled)progress=new Progress(unit,done,total,bytes);
        }
        public void measured(String unit,int done,int total,long bytes,long expected,long network){
            if(!canceled)progress=new Progress(unit,done,total,bytes,expected,network);
        }
        boolean owns(HttpURLConnection request){return !canceled&&request!=null&&connection==request;}
        private Ticket(int generation, ServerOrigin origin, boolean prefetch) {
            this.generation = generation;
            this.origin = origin;
            this.prefetch = prefetch;
        }
        public boolean canceled(){return canceled;}
        public boolean prefetch() { return prefetch; }
        public void opened(HttpURLConnection c){synchronized(RequestScope.this){if(canceled||current!=this)c.disconnect();else connection=c;}}
        public void finished(){synchronized(RequestScope.this){connection=null;}}
        private void cancel(){canceled=true;if(connection!=null){connection.disconnect();connection=null;}}
    }
    private int generation;
    private Ticket current;
    public synchronized Ticket begin(ServerOrigin origin) {
        return start(origin, false);
    }
    synchronized Ticket beginPrefetch(ServerOrigin origin) {
        return start(origin, true);
    }
    private Ticket start(ServerOrigin origin, boolean prefetch) {
        if (current != null) current.cancel();
        current = new Ticket(++generation, origin, prefetch);
        return current;
    }
    public synchronized int invalidate(){cancel();return ++generation;}
    public synchronized void cancel(){if(current!=null)current.cancel();current=null;}
    public synchronized boolean isCurrent(Ticket ticket){return ticket!=null&&ticket==current&&!ticket.canceled;}
    public synchronized boolean publish(Ticket ticket,Runnable action){if(!isCurrent(ticket))return false;action.run();return true;}
}
