import com.bayfitt.reader.gpu.OwnerFetch;
import java.io.*;
import java.nio.file.*;
import java.security.*;
public class FetchProof {
 public static void main(String[] args)throws Exception{
  for(String row:Files.readAllLines(Paths.get(args[0]))){String[] v=row.split("\t");long start=System.nanoTime();byte[] b=OwnerFetch.get(v[0],new OwnerFetch.Control(){public boolean canceled(){return false;}public void opened(java.net.HttpURLConnection c){}});StringBuilder hash=new StringBuilder();for(byte x:MessageDigest.getInstance("SHA-256").digest(b))hash.append(String.format("%02x",x&255));if(!hash.toString().equals(v[1]))throw new IOException("Digest rejected");Files.write(Paths.get(v[2]),b);System.out.println(v[3]+"\t"+b.length+"\t"+hash+"\t"+(System.nanoTime()-start)/1000000);}
 }
}
