import android.content.AttributionSource;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.ContextWrapper;
import android.os.Looper;
import android.util.Base64;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;

/**
 * Small app_process helper used by reDroid Desktop to exchange plain text with
 * the Android clipboard. It runs as the shell user (UID 2000) and talks to the
 * clipboard service through a fake com.android.shell context, similar to
 * scrcpy's server.
 */
public final class ClipboardTool {
    private static final String PACKAGE_NAME = "com.android.shell";
    private static final Class<?> ACTIVITY_THREAD_CLASS;
    private static final Object ACTIVITY_THREAD;

    static {
        try {
            if (Looper.myLooper() == null) {
                Looper.prepareMainLooper();
            }
            ACTIVITY_THREAD_CLASS = Class.forName("android.app.ActivityThread");
            Constructor<?> ctor = ACTIVITY_THREAD_CLASS.getDeclaredConstructor();
            ctor.setAccessible(true);
            ACTIVITY_THREAD = ctor.newInstance();
            Field current = ACTIVITY_THREAD_CLASS.getDeclaredField("sCurrentActivityThread");
            current.setAccessible(true);
            current.set(null, ACTIVITY_THREAD);
            Field system = ACTIVITY_THREAD_CLASS.getDeclaredField("mSystemThread");
            system.setAccessible(true);
            system.setBoolean(ACTIVITY_THREAD, true);
        } catch (Exception e) {
            throw new AssertionError(e);
        }
    }

    private static final class FakeContext extends ContextWrapper {
        FakeContext(Context base) {
            super(base);
        }

        @Override
        public String getPackageName() {
            return PACKAGE_NAME;
        }

        @Override
        public String getOpPackageName() {
            return PACKAGE_NAME;
        }

        @Override
        public Context getApplicationContext() {
            return this;
        }

        @Override
        public Context createPackageContext(String packageName, int flags) {
            return this;
        }

        @Override
        public AttributionSource getAttributionSource() {
            return new AttributionSource.Builder(2000).setPackageName(PACKAGE_NAME).build();
        }

        @Override
        public Object getSystemService(String name) {
            Object service = super.getSystemService(name);
            if (service != null && Context.CLIPBOARD_SERVICE.equals(name)) {
                try {
                    Field field = service.getClass().getDeclaredField("mContext");
                    field.setAccessible(true);
                    field.set(service, this);
                } catch (Exception e) {
                    throw new RuntimeException(e);
                }
            }
            return service;
        }
    }

    private static Context systemContext() throws Exception {
        Method method = ACTIVITY_THREAD_CLASS.getDeclaredMethod("getSystemContext");
        method.setAccessible(true);
        return (Context) method.invoke(ACTIVITY_THREAD);
    }

    private static String encodeText(CharSequence text) {
        String value = text == null ? "" : text.toString();
        return Base64.encodeToString(value.getBytes(java.nio.charset.StandardCharsets.UTF_8), Base64.NO_WRAP);
    }

    private static void fail(Throwable error) {
        String message = error.getClass().getSimpleName();
        if (error.getMessage() != null) {
            message += ": " + error.getMessage();
        }
        message = message.replace('\r', ' ').replace('\n', ' ');
        System.out.println("CLIPERR:" + message);
        System.out.flush();
    }

    public static void main(String[] args) {
        if (args.length == 0) {
            System.out.println("CLIPERR:usage");
            System.exit(2);
        }
        try {
            Context context = new FakeContext(systemContext());
            ClipboardManager manager = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
            if (manager == null) {
                System.out.println("CLIPERR:no clipboard service");
                System.exit(3);
            }
            if ("get".equals(args[0])) {
                ClipData clip = manager.getPrimaryClip();
                CharSequence text = null;
                if (clip != null && clip.getItemCount() > 0) {
                    text = clip.getItemAt(0).getText();
                }
                if (text == null) {
                    System.out.println("CLIPNONE");
                } else {
                    System.out.println("CLIPGET:" + encodeText(text));
                }
            } else if ("set".equals(args[0])) {
                BufferedReader reader = new BufferedReader(
                        new InputStreamReader(System.in, java.nio.charset.StandardCharsets.UTF_8));
                String line = reader.readLine();
                if (line == null) {
                    System.out.println("CLIPERR:missing input");
                    System.exit(2);
                }
                byte[] bytes = Base64.decode(line.trim(), Base64.DEFAULT);
                String value = new String(bytes, java.nio.charset.StandardCharsets.UTF_8);
                manager.setPrimaryClip(ClipData.newPlainText(PACKAGE_NAME, value));
                ClipData check = manager.getPrimaryClip();
                CharSequence actual = (check != null && check.getItemCount() > 0)
                        ? check.getItemAt(0).getText() : null;
                boolean ok = actual != null && value.contentEquals(actual);
                System.out.println("CLIPSET:" + (ok ? "1" : "0"));
                if (!ok) {
                    System.exit(4);
                }
            } else {
                System.out.println("CLIPERR:unknown command");
                System.exit(2);
            }
            System.out.flush();
        } catch (Throwable error) {
            fail(error);
            System.exit(1);
        }
    }
}
