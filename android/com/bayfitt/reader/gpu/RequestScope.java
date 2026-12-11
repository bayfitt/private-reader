package com.bayfitt.reader.gpu;

import java.net.HttpURLConnection;

/** Generation and origin travel together. A late open/response cannot own a newer request. */
public final class RequestScope {
    public final class Ticket implements OwnerFetch.Control {
        public final int generation;
        public final ServerOrigin origin;
        private volatile boolean canceled;
        private HttpURLConnection connection;
        private Ticket(int generation,ServerOrigin origin){this.generation=generation;this.origin=origin;}
        public boolean canceled(){return canceled;}
        public void opened(HttpURLConnection c){synchronized(RequestScope.this){if(canceled||current!=this)c.disconnect();else connection=c;}}
        public void finished(){synchronized(RequestScope.this){connection=null;}}
        private void cancel(){canceled=true;if(connection!=null){connection.disconnect();connection=null;}}
    }
    private int generation;
    private Ticket current;
    public synchronized Ticket begin(ServerOrigin origin){if(current!=null)current.cancel();current=new Ticket(++generation,origin);return current;}
    public synchronized int invalidate(){cancel();return ++generation;}
    public synchronized void cancel(){if(current!=null)current.cancel();current=null;}
    public synchronized boolean isCurrent(Ticket ticket){return ticket!=null&&ticket==current&&!ticket.canceled;}
    public synchronized boolean publish(Ticket ticket,Runnable action){if(!isCurrent(ticket))return false;action.run();return true;}
}
