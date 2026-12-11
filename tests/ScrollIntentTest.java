package com.bayfitt.reader.gpu;
public final class ScrollIntentTest {
 static int assertions;static void check(boolean ok){assertions++;if(!ok)throw new AssertionError("Scroll intent assertion "+assertions);}
 public static void main(String[] args){
  ScrollIntent intent=new ScrollIntent(1);boolean shown=true;int hides=0,reveals=0;float y=900;long t=0;intent.begin(y,t);
  // Continuous reading gesture, with repeated settling-size reverse noise.
  for(int i=0;i<180;i++){y-=3;t+=16;int action=intent.move(y,t,shown,180,false);if(action<0){shown=false;hides++;}if(action>0){shown=true;reveals++;}if(i%5==0){int noise=intent.move(y+.4f,t+1,shown,180,false);check(noise==0);y+=.4f;}}
  check(!shown&&hides==1&&reveals==0);
  // Continued movement in the same direction never flashes the controls.
  for(int i=0;i<70;i++){y-=4;t+=16;check(intent.move(y,t,shown,180,false)==0);}
  for(int i=0;i<20;i++){y+=3;t+=16;int action=intent.move(y,t,shown,180,false);if(action>0){shown=true;reveals++;}check(action>=0);}
  check(shown&&reveals==1&&hides==1);
  intent.begin(600,3000);for(int i=1;i<9;i++)check(intent.move(600-i,3000+i*16,true,180,false)==0);
  intent.begin(600,4000);check(intent.move(605,4020,false,180,true)==1);
  intent.begin(600,5000);check(intent.move(100,5010,true,180,false)==0); // fast event / layout jump does not toggle
  ScrollIntent repeated=new ScrollIntent(1);int shortHides=0;boolean controls=true;long time=0;
  for(int gesture=0;gesture<5;gesture++){repeated.begin(700,time);for(int frame=1;frame<=12;frame++){time+=16;int action=repeated.move(700-frame*5,time,controls,180,false);if(action<0){controls=false;shortHides++;}check(action<=0);}time+=200;}
  check(shortHides==1&&!controls);
  System.out.println("{\"assertions\":"+assertions+",\"continuous_down_one_hide\":true,\"noise_no_flash\":true,\"intentional_reverse_one_reveal\":true,\"top_recovery\":true,\"input\":\"same production ScrollIntent class used with raw screen coordinates, touch-only\"}");
 }
}
