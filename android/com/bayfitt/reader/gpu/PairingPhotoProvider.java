package com.bayfitt.reader.gpu;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileNotFoundException;

/** Grants the system camera access to the one temporary pairing photo. */
public final class PairingPhotoProvider extends ContentProvider {
    static File photo(Context context) {
        return new File(context.getCacheDir(), "reader-pairing-photo.jpg");
    }

    static Uri uri(Context context) {
        return new Uri.Builder().scheme("content").authority(context.getPackageName() + ".pairing-photo")
                .appendPath("capture").build();
    }

    @Override public boolean onCreate() { return true; }
    @Override public String getType(Uri uri) { return uri(getContext()).equals(uri) ? "image/jpeg" : null; }

    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!uri(getContext()).equals(uri)) throw new FileNotFoundException();
        return ParcelFileDescriptor.open(photo(getContext()), ParcelFileDescriptor.parseMode(mode));
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args, String order) {
        if (!uri(getContext()).equals(uri)) return null;
        String[] columns = projection == null ? new String[]{OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE} : projection;
        MatrixCursor cursor = new MatrixCursor(columns);
        MatrixCursor.RowBuilder row = cursor.newRow();
        for (String column : columns) {
            if (OpenableColumns.DISPLAY_NAME.equals(column)) row.add("reader-pairing-photo.jpg");
            else if (OpenableColumns.SIZE.equals(column)) row.add(photo(getContext()).length());
            else row.add(null);
        }
        return cursor;
    }

    @Override public Uri insert(Uri u, ContentValues values) { throw new UnsupportedOperationException(); }
    @Override public int update(Uri u, ContentValues values, String selection, String[] args) { throw new UnsupportedOperationException(); }
    @Override public int delete(Uri u, String selection, String[] args) { throw new UnsupportedOperationException(); }
}
