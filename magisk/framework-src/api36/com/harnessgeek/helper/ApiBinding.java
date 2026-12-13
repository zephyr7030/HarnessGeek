package com.harnessgeek.helper;

import android.app.ActivityOptions;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationChannelGroup;
import android.app.PendingIntent;
import android.content.ClipData;
import android.os.Bundle;
import android.os.IBinder;
import android.os.RemoteException;
import android.os.UserHandle;
import android.service.notification.INotificationListener;
import android.service.notification.NotificationRankingUpdate;
import android.service.notification.NotificationStats;
import android.service.notification.StatusBarNotification;
import java.util.List;
import android.service.notification.IStatusBarNotificationHolder;

/** The API36 Binder declarations used by the fixed S-MAGISK-005 operations. */
final class ApiBinding extends PlatformBinding {
    @Override
    INotificationListener newListener(NotificationSink sink) {
        return new Listener(sink);
    }

    @Override
    void sendAction(PendingIntent intent) throws PendingIntent.CanceledException {
        intent.send(ActivityOptions.makeBasic().setPendingIntentBackgroundActivityStartMode(ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOW_ALWAYS).toBundle());
    }

    static ClipData readClip(IBinder service) throws RemoteException {
        return clipboard(service).getPrimaryClip(SHELL_PACKAGE, null, 0, 0);
    }

    static void writeClip(IBinder service, ClipData clip) throws RemoteException {
        clipboard(service).setPrimaryClip(clip, SHELL_PACKAGE, null, 0, 0);
    }

    static void clearClip(IBinder service) throws RemoteException {
        clipboard(service).clearPrimaryClip(SHELL_PACKAGE, null, 0, 0);
    }

    private static final class Listener extends INotificationListener.Stub {
        private final NotificationSink sink;

        Listener(NotificationSink sink) {
            this.sink = sink;
        }

        @Override
        public void onListenerConnected(NotificationRankingUpdate update) {}
        @Override
        public void onNotificationPosted(IStatusBarNotificationHolder notificationHolder, NotificationRankingUpdate update) {
            sink.posted(fetch(notificationHolder));
        }

        @Override
        public void onNotificationPostedFull(StatusBarNotification sbn, NotificationRankingUpdate update) {
            sink.posted(sbn);
        }

        @Override
        public void onStatusBarIconsBehaviorChanged(boolean hideSilentStatusIcons) {}
        @Override
        public void onNotificationRemoved(IStatusBarNotificationHolder notificationHolder, NotificationRankingUpdate update, NotificationStats stats, int reason) {
            sink.removed(fetch(notificationHolder));
        }

        @Override
        public void onNotificationRemovedFull(StatusBarNotification sbn, NotificationRankingUpdate update, NotificationStats stats, int reason) {
            sink.removed(sbn);
        }

        @Override
        public void onNotificationRankingUpdate(NotificationRankingUpdate update) {}
        @Override
        public void onListenerHintsChanged(int hints) {}
        @Override
        public void onInterruptionFilterChanged(int interruptionFilter) {}
        @Override
        public void onNotificationChannelModification(String pkgName, UserHandle user, NotificationChannel channel, int modificationType) {}
        @Override
        public void onNotificationChannelGroupModification(String pkgName, UserHandle user, NotificationChannelGroup group, int modificationType) {}
        @Override
        public void onNotificationEnqueuedWithChannel(IStatusBarNotificationHolder notificationHolder, NotificationChannel channel, NotificationRankingUpdate update) {}
        @Override
        public void onNotificationEnqueuedWithChannelFull(StatusBarNotification sbn, NotificationChannel channel, NotificationRankingUpdate update) {}
        @Override
        public void onNotificationSnoozedUntilContext(IStatusBarNotificationHolder notificationHolder, String snoozeCriterionId) {}
        @Override
        public void onNotificationSnoozedUntilContextFull(StatusBarNotification sbn, String snoozeCriterionId) {}
        @Override
        public void onNotificationsSeen(List<String> keys) {}
        @Override
        public void onPanelRevealed(int items) {}
        @Override
        public void onPanelHidden() {}
        @Override
        public void onNotificationVisibilityChanged(String key, boolean isVisible) {}
        @Override
        public void onNotificationExpansionChanged(String key, boolean userAction, boolean expanded) {}
        @Override
        public void onNotificationDirectReply(String key) {}
        @Override
        public void onSuggestedReplySent(String key, CharSequence reply, int source) {}
        @Override
        public void onActionClicked(String key, Notification.Action action, int source) {}
        @Override
        public void onNotificationClicked(String key) {}
        @Override
        public void onAllowedAdjustmentsChanged() {}
        @Override
        public void onNotificationFeedbackReceived(String key, NotificationRankingUpdate update, Bundle feedback) {}
        private StatusBarNotification fetch(IStatusBarNotificationHolder holder) {
            try {
                return holder.get();
            } catch (RemoteException | RuntimeException error) {
                sink.invalidateAll();
                return null;
            }
        }
    }
}
