package smooth;

import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.ContentProviderClient;
import android.content.Context;
import android.content.res.AssetFileDescriptor;
import android.database.Cursor;
import android.net.Uri;
import android.os.Looper;
import android.provider.OpenableColumns;
import android.webkit.MimeTypeMap;
import com.genymobile.scrcpy.FakeContext;
import java.io.BufferedOutputStream;
import java.io.DataOutputStream;
import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Runs on the phone, next to the server of scrcpy, which gives it a context. Whenever pictures, videos or other files are
 * copied, it writes them to its output, as `media.rs` reads them. It ends with its input.
 */
public final class Copied {
    /** Nobody waits for more than this. */
    private static final long LARGEST = 2L << 30;
    private static final int MOST = 100;
    /** From here on a notification says how far it is, as `media.rs` does on the computer. */
    private static final long LARGE = 10 << 20;

    private static final class One {
        String name;
        long size;
        AssetFileDescriptor file;
    }

    private final Context context = FakeContext.get();
    private final ClipboardManager board = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
    private final ExecutorService sender = Executors.newSingleThreadExecutor();
    private final AtomicInteger last = new AtomicInteger();
    private final DataOutputStream out;
    private final String doing;
    private final String done;
    private String before = "";
    private Notice notice;
    private String title = "";
    private long told;

    private Copied(OutputStream out, String doing, String done) {
        this.doing = doing;
        this.done = done;
        this.out = new DataOutputStream(new BufferedOutputStream(out, 1 << 16));
    }

    public static void main(String[] args) throws Exception {
        OutputStream out = new FileOutputStream(FileDescriptor.out);
        Notice.prepare();
        Copied copied = new Copied(out, args[0], args[1]);
        copied.out.writeByte('H');
        copied.out.flush();
        copied.board.addPrimaryClipChangedListener(copied::changed);
        Thread end = new Thread(() -> {
            try {
                while (System.in.read() >= 0) {
                    // Nothing is said to us.
                }
            } catch (IOException e) {
                // It is over as well.
            }
            copied.notice(-1, true);
            System.exit(0);
        });
        end.start();
        if (args.length > 2) {
            // For trials: what is on the clipboard already.
            copied.changed();
        }
        Looper.loop();
    }

    private void changed() {
        ClipData clip = board.getPrimaryClip();
        if (clip == null) {
            return;
        }
        List<Uri> uris = new ArrayList<>();
        for (int i = 0; i < clip.getItemCount() && uris.size() < MOST; i++) {
            Uri u = clip.getItemAt(i).getUri();
            if (u != null && "content".equals(u.getScheme())) {
                uris.add(u);
            }
        }
        // Some phones tell twice.
        ClipDescription about = clip.getDescription();
        String now = uris + " " + about.getTimestamp();
        if (now.equals(before)) {
            return;
        }
        before = now;
        int turn = last.incrementAndGet();
        if (uris.isEmpty()) {
            return;
        }
        // Opened at once: we may read them only for as long as they are on the clipboard.
        List<One> all = new ArrayList<>();
        for (Uri u : uris) {
            One one = open(u);
            if (one != null) {
                all.add(one);
            }
        }
        sender.execute(() -> {
            try {
                send(all, turn);
            } catch (IOException e) {
                notice(-1, true);
                System.exit(1);
            }
        });
    }

    private One open(Uri u) {
        // Not closed: that would need a part of the context that is not there.
        ContentProviderClient from = context.getContentResolver().acquireContentProviderClient(u);
        if (from == null) {
            return null;
        }
        One one = new One();
        try {
            one.file = from.openAssetFile(u, "r");
            if (one.file == null) {
                return null;
            }
            one.size = one.file.getLength();
            if (one.size > LARGEST) {
                one.file.close();
                return null;
            }
        } catch (Exception e) {
            return null;
        }
        try (Cursor c = from.query(u, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            one.name = c != null && c.moveToFirst() ? c.getString(0) : null;
        } catch (Exception e) {
            // It gets a name below.
        }
        if (one.name == null || one.name.isEmpty()) {
            one.name = "Phone";
        }
        if (one.name.lastIndexOf('.') <= 0) {
            String end = null;
            try {
                end = MimeTypeMap.getSingleton().getExtensionFromMimeType(from.getType(u));
            } catch (Exception e) {
                // Then it has none.
            }
            one.name += end == null ? "" : "." + end;
        }
        return one;
    }

    /** Says how far it is, now and then, or takes that away. It can do without. */
    private synchronized void notice(int percent, boolean over) {
        try {
            if (over) {
                if (notice != null) {
                    notice.end(percent == 100);
                    notice = null;
                }
                return;
            }
            long now = System.currentTimeMillis();
            if (notice == null) {
                notice = new Notice(title, doing, done);
            } else if (now - told < 500) {
                return;
            }
            told = now;
            notice.at(percent);
        } catch (ReflectiveOperationException | RuntimeException e) {
            // Then the phone says nothing.
        }
    }

    private void send(List<One> all, int turn) throws IOException {
        long total = 0;
        long done = 0;
        for (One one : all) {
            total = one.size < 0 || total < 0 ? -1 : total + one.size;
        }
        title = all.isEmpty() ? "" : all.get(0).name + (all.size() > 1 ? " +" + (all.size() - 1) : "");
        out.writeByte('C');
        out.writeInt(all.size());
        // Less than nothing: nobody knows.
        out.writeLong(total);
        byte[] piece = new byte[1 << 16];
        for (One one : all) {
            out.writeUTF(one.name.length() > 200 ? one.name.substring(one.name.length() - 200) : one.name);
            out.flush();
            int end = 0;
            try (AssetFileDescriptor f = one.file; InputStream in = f.createInputStream()) {
                for (long sent = 0;;) {
                    int n;
                    try {
                        n = turn == last.get() && sent <= LARGEST ? in.read(piece) : -2;
                    } catch (IOException e) {
                        n = -2;
                    }
                    if (n < 0) {
                        end = n + 1;
                        break;
                    }
                    if (n > 0) {
                        out.writeInt(n);
                        out.write(piece, 0, n);
                        sent += n;
                        done += n;
                        if (Math.max(total, done) > LARGE) {
                            notice(total < 0 ? -1 : (int) Math.min(99, done * 100 / total), false);
                        }
                    }
                }
            }
            // 0 for the whole file, -1 if it broke off.
            out.writeInt(end);
        }
        // Something else has been copied in the meantime, and this is of no use any more.
        boolean wanted = turn == last.get();
        out.writeByte(wanted ? 'E' : 'X');
        out.flush();
        notice(wanted ? 100 : -1, true);
    }
}
