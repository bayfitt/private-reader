package com.bayfitt.reader.gpu;

import android.content.Context;
import android.graphics.Bitmap;
import android.widget.ImageView;

final class ReadingPreview extends ImageView {
    private String options;
    private int hebrew, english, latin, columns;
    private boolean posted, trope;
    private String rendered;

    ReadingPreview(Context context) {
        super(context);
        setAdjustViewBounds(true);
        setMaxHeight(Math.round(165 * getResources().getDisplayMetrics().density));
        setScaleType(ScaleType.FIT_CENTER);
        setContentDescription("Reading preview with a short verse and a long translation");
    }

    void update(String options, int hebrew, int english, int latin, boolean trope, int columns) {
        this.options=options;
        this.hebrew=hebrew;
        this.english=english;
        this.latin=latin;
        this.trope=trope;
        this.columns=columns;
        requestPreview();
    }

    @Override protected void onSizeChanged(int width,int height,int previousWidth,int previousHeight) {
        super.onSizeChanged(width,height,previousWidth,previousHeight);
        if(width!=previousWidth)requestPreview();
    }

    private void requestPreview() {
        if(posted||options==null||getWidth()<40)return;
        posted=true;
        postOnAnimation(()->{
            posted=false;
            int width=Math.min(1440,getWidth());
            if(width<40)return;
            String key=options+"/"+width+"/"+hebrew+"/"+english+"/"+latin+"/"+trope+"/"+columns;
            if(key.equals(rendered))return;
            int[] pixels=MainActivity.nativePreview(options,width,getResources().getDisplayMetrics().density,
                hebrew,english,latin,trope,columns);
            if(pixels!=null&&pixels.length>=width){
                setImageBitmap(Bitmap.createBitmap(pixels,width,pixels.length/width,Bitmap.Config.ARGB_8888));
                rendered=key;
            }
        });
    }
}
