package com.bayfitt.reader.gpu;

import java.nio.file.*;
import java.util.regex.*;
import java.util.stream.Stream;

public final class PrintEntryProof {
    private static long number(String json,String key){
        Matcher match=Pattern.compile("\""+key+"\"\\s*:\\s*(\\d+)").matcher(json);
        if(!match.find())throw new AssertionError(json);
        return Long.parseLong(match.group(1));
    }
    private static String ok(String json){
        if(json.contains("\"error\""))throw new AssertionError(json);
        return json;
    }
    public static void main(String[] args)throws Exception{
        System.load(Paths.get(args[0]).toAbsolutePath().toString());
        Path output=Paths.get(args[1]);Files.createDirectories(output);
        Path workspace=Files.createTempDirectory("reader-print-entry-");
        long job=PrintBridge.create(workspace.toString());
        if(job==0)throw new AssertionError("Create failed");
        try{
            byte[] source=Files.readAllBytes(Paths.get(args[2]));
            int from=Integer.parseInt(args[3]),through=Integer.parseInt(args[4]);
            boolean library=args.length>6&&args[6].equals("library");
            byte[] tampered=source.clone();tampered[0]^=1;
            String rejected=library?PrintBridge.addLibrary(job,tampered,from,through):PrintBridge.add(job,tampered,"Proverbs",21,from,through);
            if(!rejected.contains(library?"error":"digest mismatch"))throw new AssertionError("Digest gate bypassed");
            String added=ok(library?PrintBridge.addLibrary(job,source,from,through):PrintBridge.add(job,source,"Proverbs",21,from,through));
            Files.copy(workspace.resolve("chapter-0.json"),output.resolve("verified-verses.json"),StandardCopyOption.REPLACE_EXISTING);
            String settings=new String(Files.readAllBytes(Paths.get(args[5])),"UTF-8");
            PrintBridge.cancel(job);
            if(!PrintBridge.build(job,settings).contains("Canceled"))throw new AssertionError("Canceled build accepted");
            PrintBridge.reset(job);
            String built=ok(PrintBridge.build(job,settings));
            long snapshot=number(built,"snapshot"),count=number(built,"pages");
            StringBuilder pages=new StringBuilder("[");
            for(int page=1;page<=count;page++){if(page>1)pages.append(',');pages.append(page);}
            pages.append(']');
            String written=ok(PrintBridge.pdf(job,snapshot,pages.toString(),output.resolve("sample.pdf").toAbsolutePath().toString()));
            Matcher size=Pattern.compile("(\"size\"\\s*:\\s*)([0-9.]+)").matcher(settings);
            if(!size.find())throw new AssertionError("No print size");
            double originalSize=Double.parseDouble(size.group(2));
            String revised=settings.substring(0,size.start(2))+(originalSize<47?originalSize+1:originalSize-1)+settings.substring(size.end(2));
            String rebuilt=ok(PrintBridge.build(job,revised));
            long revisedSnapshot=number(rebuilt,"snapshot");
            ok(PrintBridge.pdf(job,revisedSnapshot,"[1]",workspace.resolve("reflow.pdf").toString()));
            ok(PrintBridge.pdf(job,snapshot,pages.toString(),workspace.resolve("original-again.pdf").toString()));
            if(!java.util.Arrays.equals(Files.readAllBytes(output.resolve("sample.pdf")),Files.readAllBytes(workspace.resolve("original-again.pdf"))))throw new AssertionError("Reflow mutated the original snapshot");
            if(java.util.Arrays.equals(Files.readAllBytes(output.resolve("sample.pdf")),Files.readAllBytes(workspace.resolve("reflow.pdf"))))throw new AssertionError("Print size did not affect PDF");
            PrintBridge.dropSnapshot(job,revisedSnapshot);
            if(count>=2)ok(PrintBridge.pdf(job,snapshot,"[2]",output.resolve("subset-original-page-2.pdf").toAbsolutePath().toString()));
            try(Stream<Path> files=Files.list(workspace.resolve("snapshot-"+snapshot))){
                for(Path path:(Iterable<Path>)files::iterator)Files.copy(path,output.resolve(path.getFileName()),StandardCopyOption.REPLACE_EXISTING);
            }
            PrintBridge.cancel(job);
            if(!PrintBridge.pdf(job,snapshot,"[1]",output.resolve("canceled.pdf").toString()).contains("Canceled"))throw new AssertionError("Canceled PDF accepted");
            if(Files.exists(output.resolve("canceled.pdf")))throw new AssertionError("Canceled PDF created");
            PrintBridge.reset(job);
            PrintBridge.dropSnapshot(job,snapshot);
            if(!PrintBridge.pdf(job,snapshot,"[1]",output.resolve("closed.pdf").toString()).contains("Snapshot closed"))throw new AssertionError("Closed snapshot accepted");
            Files.write(output.resolve("entry-receipt.json"),("{\"entry\":\"production PrintBridge Java/JNI create/add/build/pdf/cancel/reset/dropSnapshot/release\",\"added\":"+added+",\"built\":"+built+",\"written\":"+written+",\"digest_rejection\":true,\"cancellation\":true,\"snapshot_isolation\":true,\"Android_UI_executed\":false}\n").getBytes("UTF-8"));
        }finally{PrintBridge.release(job);}
        if(Files.exists(workspace))throw new AssertionError("Job files retained after release");
    }
}
