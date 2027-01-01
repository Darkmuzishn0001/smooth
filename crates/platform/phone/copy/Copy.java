package smooth.copy;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.ContentResolver;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.OpenableColumns;
import android.view.Gravity;
import android.webkit.MimeTypeMap;
import android.widget.FrameLayout;
import android.widget.ProgressBar;
import android.widget.Toast;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;

/**
 * Puts what is shared with it on the clipboard. Android lets it read shared files only for as long as it is open, so it keeps
 * copies, for whoever pastes them: those of the last time, and no others.
 */
public final class Copy extends Activity {
    private volatile boolean gone;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Intent in = getIntent();
        List<Uri> uris = new ArrayList<>();
        if (Intent.ACTION_SEND_MULTIPLE.equals(in.getAction())) {
            List<Uri> all = in.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
            uris.addAll(all == null ? new ArrayList<>() : all);
        } else if (in.getParcelableExtra(Intent.EXTRA_STREAM) instanceof Uri) {
            uris.add(in.getParcelableExtra(Intent.EXTRA_STREAM));
        }
        uris.removeIf(u -> u == null || !ContentResolver.SCHEME_CONTENT.equals(u.getScheme()));
        if (uris.isEmpty()) {
            CharSequence text = in.getCharSequenceExtra(Intent.EXTRA_TEXT);
            finish(text == null ? null : ClipData.newPlainText("", text));
            return;
        }
        Handler here = new Handler(Looper.getMainLooper());
        // Most are there at once. Only for a large one is there something to see.
        here.postDelayed(this::turn, 300);
        new Thread(() -> {
            ClipData clip = null;
            try {
                clip = keep(uris);
            } catch (IOException | RuntimeException e) {
                // It says so below.
            }
            ClipData done = clip;
            here.post(() -> finish(done));
        }).start();
    }

    @Override
    protected void onDestroy() {
        gone = true;
        super.onDestroy();
    }

    private void turn() {
        if (!isFinishing()) {
            setContentView(new ProgressBar(this), new FrameLayout.LayoutParams(-2, -2, Gravity.CENTER));
        }
    }

    private void finish(ClipData clip) {
        if (gone || isFinishing()) {
            return;
        }
        if (clip != null) {
            ((ClipboardManager) getSystemService(CLIPBOARD_SERVICE)).setPrimaryClip(clip);
        }
        Toast.makeText(this, clip == null ? R.string.failed : R.string.done, Toast.LENGTH_SHORT).show();
        finish();
    }

    private ClipData keep(List<Uri> uris) throws IOException {
        File all = Files.folder(this);
        File dir = new File(all, Long.toString(System.currentTimeMillis()));
        ClipData clip = null;
        try {
            for (int i = 0; i < uris.size(); i++) {
                // Two of them can have the same name.
                File to = new File(new File(dir, Integer.toString(i)), name(uris.get(i)));
                if (!to.getParentFile().mkdirs()) {
                    throw new IOException();
                }
                try (InputStream in = getContentResolver().openInputStream(uris.get(i)); OutputStream out = new FileOutputStream(to)) {
                    byte[] piece = new byte[1 << 18];
                    for (int n; (n = in.read(piece)) >= 0;) {
                        if (gone) {
                            throw new IOException();
                        }
                        out.write(piece, 0, n);
                    }
                }
                Uri uri = Files.uri(this, to);
                if (clip == null) {
                    clip = ClipData.newUri(getContentResolver(), to.getName(), uri);
                } else {
                    clip.addItem(getContentResolver(), new ClipData.Item(uri));
                }
            }
        } catch (IOException | RuntimeException e) {
            delete(dir);
            throw e;
        }
        File[] old = all.listFiles();
        for (File f : old == null ? new File[0] : old) {
            if (!f.equals(dir)) {
                delete(f);
            }
        }
        return clip;
    }

    private String name(Uri u) {
        String name = null;
        try (Cursor c = getContentResolver().query(u, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            name = c != null && c.moveToFirst() ? c.getString(0) : null;
        } catch (RuntimeException e) {
            // It gets one below.
        }
        name = name == null ? "" : name.replaceAll("[/\\p{Cntrl}]", "_");
        // The system takes no longer ones.
        name = name.substring(Math.max(0, name.length() - 80));
        if (name.isEmpty() || name.equals(".") || name.equals("..")) {
            name = "Shared";
        }
        if (name.lastIndexOf('.') <= 0) {
            String end = MimeTypeMap.getSingleton().getExtensionFromMimeType(getContentResolver().getType(u));
            name += end == null ? "" : "." + end;
        }
        return name;
    }

    private static void delete(File f) {
        File[] in = f.listFiles();
        for (File g : in == null ? new File[0] : in) {
            delete(g);
        }
        f.delete();
    }
}
