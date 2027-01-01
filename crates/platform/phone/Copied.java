package smooth;

import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.ContentProviderClient;
import android.content.Context;
import android.content.res.AssetFileDescriptor;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.ImageDecoder;
import android.media.MediaMetadataRetriever;
import android.net.Uri;
import android.os.Looper;
import android.provider.OpenableColumns;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.webkit.MimeTypeMap;
import com.genymobile.scrcpy.FakeContext;
import java.io.BufferedOutputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Runs on the phone, next to the server of scrcpy, which gives it a context. Whenever pictures, videos or other files are
 * copied, it tells so and keeps them open. What is in them it writes to its output only when it is asked to, as `media.rs` does.
 * It ends with its input.
 */
public final class Copied {
    /** Nobody waits for more than this. */
    private static final long LARGEST = 2L << 30;
    private static final int MOST = 100;
    /** From here on a notification says how far it is, as `media.rs` does on the computer. */
    private static final long LARGE = 10 << 20;
    /** The longer side of a small picture, about. */
    private static final int SMALL = 480;

    private static final class One {
        String name;
        long size;
        AssetFileDescriptor file;
    }

    private final Context context = FakeContext.get();
    private final ClipboardManager board = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
    private final ExecutorService teller = Executors.newSingleThreadExecutor();
    private final ExecutorService sender = Executors.newSingleThreadExecutor();
    /** What can still be asked for. */
    private final Map<Integer, List<One>> kept = new ConcurrentHashMap<>();
    private int last;
    /** Whoever holds it can write a whole message. */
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
                DataInputStream in = new DataInputStream(System.in);
                for (;;) {
                    int what = in.readByte();
                    int id = in.readInt();
                    if (what == 'G') {
                        copied.sender.execute(() -> copied.orEnd(() -> copied.send(id)));
                    } else {
                        copied.sender.execute(() -> copied.forget(id));
                    }
                }
            } catch (IOException e) {
                // It is over.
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
        if (all.isEmpty()) {
            return;
        }
        int id = ++last;
        kept.put(id, all);
        teller.execute(() -> orEnd(() -> tell(id, all)));
    }

    private interface Writes {
        void run() throws IOException;
    }

    /** Without the computer there is nothing left to do. */
    private void orEnd(Writes w) {
        try {
            w.run();
        } catch (IOException e) {
            notice(-1, true);
            System.exit(1);
        }
    }

    private void forget(int id) {
        List<One> all = kept.remove(id);
        for (One one : all == null ? new ArrayList<One>() : all) {
            try {
                one.file.close();
            } catch (IOException e) {
                // It is as good as closed.
            }
        }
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
        one.name = one.name.substring(Math.max(0, one.name.length() - 200));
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

    private static long total(List<One> all) {
        long total = 0;
        for (One one : all) {
            total = one.size < 0 || total < 0 ? -1 : total + one.size;
        }
        return total;
    }

    /** What was copied: its number, how large all of it is (less than nothing: nobody knows), the names, and a small picture. */
    private void tell(int id, List<One> all) throws IOException {
        byte[] small = new byte[0];
        try {
            small = small(all.get(0));
        } catch (Throwable e) {
            // Then it is a file like any other.
        }
        synchronized (out) {
            out.writeByte('C');
            out.writeInt(id);
            out.writeLong(total(all));
            out.writeInt(all.size());
            for (One one : all) {
                byte[] name = one.name.getBytes(StandardCharsets.UTF_8);
                out.writeShort(name.length);
                out.write(name);
            }
            out.writeInt(small.length);
            out.write(small);
            out.flush();
        }
    }

    private static byte[] small(One one) throws Exception {
        String type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(one.name.substring(one.name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT));
        if (type == null || one.size <= 0) {
            return new byte[0];
        }
        Bitmap b = null;
        // All who read it share one place in the file.
        Os.lseek(one.file.getFileDescriptor(), 0, OsConstants.SEEK_SET);
        if (type.startsWith("image/")) {
            AssetFileDescriptor again = new AssetFileDescriptor(one.file.getParcelFileDescriptor().dup(), one.file.getStartOffset(), one.size);
            b = ImageDecoder.decodeBitmap(ImageDecoder.createSource(() -> again), (d, info, source) -> {
                int longer = Math.max(info.getSize().getWidth(), info.getSize().getHeight());
                d.setAllocator(ImageDecoder.ALLOCATOR_SOFTWARE);
                d.setTargetSampleSize(Math.max(1, longer / SMALL));
            });
        } else if (type.startsWith("video/")) {
            MediaMetadataRetriever m = new MediaMetadataRetriever();
            m.setDataSource(one.file.getFileDescriptor(), one.file.getStartOffset(), one.size);
            b = m.getScaledFrameAtTime(-1, MediaMetadataRetriever.OPTION_CLOSEST_SYNC, SMALL, SMALL);
            m.release();
        }
        ByteArrayOutputStream to = new ByteArrayOutputStream();
        if (b != null) {
            b.compress(Bitmap.CompressFormat.JPEG, 85, to);
        }
        return to.toByteArray();
    }

    /** All that is in them: B and the number, P with a piece, F after each file and whether it is whole, E. */
    private void send(int id) throws IOException {
        List<One> all = kept.getOrDefault(id, new ArrayList<>());
        long total = total(all);
        long done = 0;
        boolean complete = !all.isEmpty();
        title = all.isEmpty() ? "" : all.get(0).name + (all.size() > 1 ? " +" + (all.size() - 1) : "");
        synchronized (out) {
            out.writeByte('B');
            out.writeInt(id);
        }
        byte[] piece = new byte[1 << 16];
        for (One one : all) {
            boolean whole = false;
            try (AssetFileDescriptor f = new AssetFileDescriptor(one.file.getParcelFileDescriptor().dup(), one.file.getStartOffset(), one.file.getDeclaredLength())) {
                try {
                    Os.lseek(f.getFileDescriptor(), 0, OsConstants.SEEK_SET);
                } catch (ErrnoException e) {
                    // It can be read only once.
                }
                InputStream in = f.createInputStream();
                for (long sent = 0; sent <= LARGEST;) {
                    int n;
                    try {
                        n = in.read(piece);
                    } catch (IOException e) {
                        break;
                    }
                    if (n < 0) {
                        whole = true;
                        break;
                    }
                    synchronized (out) {
                        out.writeByte('P');
                        out.writeInt(n);
                        out.write(piece, 0, n);
                    }
                    sent += n;
                    done += n;
                    if (Math.max(total, done) > LARGE) {
                        notice(total < 0 ? -1 : (int) Math.min(99, done * 100 / total), false);
                    }
                }
            }
            complete &= whole;
            synchronized (out) {
                out.writeByte('F');
                out.writeBoolean(whole);
            }
        }
        synchronized (out) {
            out.writeByte('E');
            out.flush();
        }
        notice(complete ? 100 : -1, true);
        if (complete) {
            forget(id);
        }
    }
}
