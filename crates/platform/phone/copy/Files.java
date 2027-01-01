package smooth.copy;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.webkit.MimeTypeMap;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.util.Locale;

/** Hands the copies to those whom Android lets read what is on the clipboard, and to nobody else. */
public final class Files extends ContentProvider {
    static File folder(Context c) {
        return new File(c.getCacheDir(), "copied");
    }

    static Uri uri(Context c, File f) {
        Uri.Builder b = new Uri.Builder().scheme("content").authority("smooth.copy.files");
        for (String part : f.getPath().substring(folder(c).getPath().length() + 1).split("/")) {
            b.appendPath(part);
        }
        return b.build();
    }

    private File file(Uri u) throws FileNotFoundException {
        try {
            File all = folder(getContext()).getCanonicalFile();
            File f = new File(all, String.join("/", u.getPathSegments())).getCanonicalFile();
            if (f.getPath().startsWith(all.getPath() + "/") && f.isFile()) {
                return f;
            }
        } catch (IOException e) {
            // There is no such file.
        }
        throw new FileNotFoundException();
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri u, String mode) throws FileNotFoundException {
        return ParcelFileDescriptor.open(file(u), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public String getType(Uri u) {
        String name = u.getLastPathSegment();
        String end = name == null ? "" : name.substring(name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT);
        String type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(end);
        return type == null ? "application/octet-stream" : type;
    }

    @Override
    public Cursor query(Uri u, String[] what, String selection, String[] with, String order) {
        String[] columns = what == null ? new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE} : what;
        MatrixCursor c = new MatrixCursor(columns, 1);
        try {
            File f = file(u);
            MatrixCursor.RowBuilder row = c.newRow();
            for (String n : columns) {
                row.add(OpenableColumns.DISPLAY_NAME.equals(n) ? f.getName() : OpenableColumns.SIZE.equals(n) ? f.length() : null);
            }
        } catch (FileNotFoundException e) {
            // Nothing is known about it.
        }
        return c;
    }

    @Override
    public Uri insert(Uri u, ContentValues v) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int update(Uri u, ContentValues v, String selection, String[] with) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int delete(Uri u, String selection, String[] with) {
        throw new UnsupportedOperationException();
    }
}
