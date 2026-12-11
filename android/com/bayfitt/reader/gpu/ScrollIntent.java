package com.bayfitt.reader.gpu;
/** Header hysteresis uses screen coordinates and deliberate finger movement only.
 * Fling/settling, layout callbacks, tiny motion and pinch never drive it. */
final class ScrollIntent {
 private float last,travel,reverseTravel;private int direction;private long started,reverseStarted;private final float density;
 ScrollIntent(float density){this.density=density;}
 void reset(){travel=reverseTravel=0;direction=0;}
 void begin(float rawY,long time){last=rawY;reverseTravel=0;started=time;}
 // -1 hide, +1 reveal, 0 keep. Reading down is positive content movement.
 int move(float rawY,long time,boolean shown,float headerHeight,boolean atTop){
  float delta=last-rawY;last=rawY;if(Math.abs(delta)<1.25f*density)return 0;
  int next=delta>0?1:-1;
  if(next<0&&atTop){travel=0;return shown?0:1;}
  if(direction==0){direction=next;started=time;}
  if(next!=direction){if(reverseTravel==0)reverseStarted=time;reverseTravel+=Math.abs(delta);if(reverseTravel<8*density)return 0;direction=next;travel=reverseTravel;reverseTravel=0;started=reverseStarted;}
  else reverseTravel=0;
  travel+=Math.abs(delta);
  float threshold=(next>0?Math.max(72*density,headerHeight+24*density):42*density);
  if(time-started<85||travel<threshold)return 0;
  travel=0;started=time;
  return next>0?(shown?-1:0):(shown?0:1);
 }
}
