package smooth;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.Context;
import android.graphics.drawable.Icon;
import android.os.Looper;
import com.genymobile.scrcpy.FakeContext;
import com.genymobile.scrcpy.Workarounds;
import java.io.DataInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.io.PrintStream;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;

/**
 * A quiet notification with how far files are on their way. As a program of its own it is for those from the computer and hears
 * from `files.rs`: three texts, then P and the percent, and D when all is there. Without that the notification just goes.
 */
final class Notice {
    private static final String CHANNEL = "smooth";
    /** What has arrived. The next one takes its place. */
    private static final int DONE = 1;
    /** If nobody can take it away any more, Android does. */
    private static final long LOST = 60_000;

    private final Context context = FakeContext.get();
    private final NotificationManager manager = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
    private final int own = 2 + (int) (System.nanoTime() & 0xffffff);
    private final String title;
    private final String doing;
    private final String done;

    Notice(String title, String doing, String done) throws ReflectiveOperationException {
        this.title = title;
        this.doing = doing;
        this.done = done;
        // It would speak for Android itself, which it may not.
        Field f = NotificationManager.class.getDeclaredField("mContext");
        f.setAccessible(true);
        f.set(manager, context);
        manager.createNotificationChannel(new NotificationChannel(CHANNEL, "Smooth", NotificationManager.IMPORTANCE_LOW));
        manager.cancel(DONE);
    }

    /** Less than nothing: nobody knows. */
    void at(int percent) {
        Notification.Builder b = about(doing, android.R.drawable.stat_sys_download).setOngoing(true).setOnlyAlertOnce(true);
        b.setTimeoutAfter(LOST).setProgress(100, Math.max(percent, 0), percent < 0);
        manager.notify(own, (percent < 0 ? b : b.setSubText(percent + "%")).build());
    }

    void end(boolean arrived) {
        manager.cancel(own);
        if (arrived) {
            manager.notify(DONE, about(done, android.R.drawable.stat_sys_download_done).setAutoCancel(true).build());
        }
    }

    private Notification.Builder about(String text, int icon) {
        return new Notification.Builder(context, CHANNEL).setContentTitle(title).setContentText(text).setSmallIcon(Icon.createWithResource("android", icon));
    }

    /** Gets this program ready. Whatever Android has to say must not get in between. */
    static void prepare() {
        PrintStream nowhere = new PrintStream(new OutputStream() {
            @Override
            public void write(int b) {
            }
        });
        System.setOut(nowhere);
        System.setErr(nowhere);
        Looper.prepareMainLooper();
        Workarounds.apply();
    }

    public static void main(String[] args) throws Exception {
        prepare();
        DataInputStream in = new DataInputStream(System.in);
        Notice n = new Notice(text(in), text(in), text(in));
        boolean arrived = false;
        try {
            int what;
            while ((what = in.read()) == 'P') {
                n.at(in.readByte());
            }
            arrived = what == 'D';
        } catch (IOException e) {
            // The computer has gone.
        }
        n.end(arrived);
        // What was said last may still be on its way.
        Thread.sleep(300);
        System.exit(0);
    }

    private static String text(DataInputStream in) throws IOException {
        byte[] b = new byte[in.readUnsignedShort()];
        in.readFully(b);
        return new String(b, StandardCharsets.UTF_8);
    }
}
