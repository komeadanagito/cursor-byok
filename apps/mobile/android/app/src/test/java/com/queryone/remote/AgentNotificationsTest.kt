package com.queryone.remote

import android.app.Activity
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Intent
import android.content.IntentFilter
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.ProcessLifecycleOwner
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [24, 26, 33, 36])
class AgentNotificationsTest {
  private lateinit var context: Application
  private lateinit var manager: NotificationManager
  private lateinit var lifecycle: LifecycleRegistry

  private val deviceId = "device-1"
  private val accountHash = "a".repeat(64)
  private val machineId = "0123456789abcdef0123456789abcdef"
  private val sessionPath = "/m/$machineId/s/thread-1"

  @Before
  fun setUp() {
    context = RuntimeEnvironment.getApplication()
    manager = context.getSystemService(NotificationManager::class.java)
    shadowOf(manager).setNotificationsEnabled(true)
    lifecycle = ProcessLifecycleOwner.get().lifecycle as LifecycleRegistry
    lifecycle.currentState = Lifecycle.State.CREATED

    val launcher = ComponentName(context, Activity::class.java)
    shadowOf(context.packageManager).addActivityIfNotPresent(launcher)
    shadowOf(context.packageManager).addIntentFilterForActivity(
      launcher,
      IntentFilter(Intent.ACTION_MAIN).apply {
        addCategory(Intent.CATEGORY_LAUNCHER)
      }
    )
    AgentNotifications.clear(context)
    AgentNotifications.configure(context, deviceId, accountHash, "queryone", true)
    AgentNotifications.setThreadOnScreen(sessionPath)
  }

  private fun payload(alertId: String, active: Boolean) = mapOf(
    "t3_kind" to "agent_activity",
    "device_id" to deviceId,
    "user_hash" to AgentNotifications.computeUserHash(accountHash, deviceId),
    "updated_at" to System.currentTimeMillis().toString(),
    "active" to active.toString(),
    "activity_title" to "1 active agent",
    "activity_body" to "Working: Fix build · cursor-byok",
    "activity_path" to sessionPath,
    "alert_id" to alertId,
    "alert_group" to "$machineId/thread-1",
    "alert_title" to "Fix build",
    "alert_body" to "Done: cursor-byok",
    "alert_path" to sessionPath,
  )

  @Test
  fun liveUpdatePromotionRulesAndQueryOneDeepLinkApplyAcrossSdkVersions() {
    val data = payload("approval-1", true) + mapOf(
      "activity_line_0" to "Approval\tFix mobile build\tcursor-byok",
      "activity_phase" to "waiting_for_approval",
      "activity_active_count" to "1",
      "activity_attention_count" to "1",
    )
    AgentNotifications.receive(context, data)

    val card = manager.activeNotifications.single { it.tag == AgentNotifications.ACTIVITY_TAG }.notification
    val alert = manager.activeNotifications.single { it.tag.startsWith(AgentNotifications.ALERT_TAG) }.notification

    assertTrue(NotificationCompat.isRequestPromotedOngoing(card))
    assertFalse(NotificationCompat.isRequestPromotedOngoing(alert))
    // Live Updates on Android 16 must remain uncolorized to qualify for promotion.
    assertFalse(card.extras.getBoolean(NotificationCompat.EXTRA_COLORIZED))
    assertTrue(card.flags and Notification.FLAG_ONGOING_EVENT != 0)
    assertEquals("Approve", card.extras.getString(NotificationCompat.EXTRA_SHORT_CRITICAL_TEXT))
    assertEquals(
      "queryone://m/$machineId/s/thread-1",
      shadowOf(card.contentIntent).savedIntent.dataString
    )
    assertEquals(listOf("Approve", "Dismiss"), card.actions.map { it.title.toString() })
  }

  @Test
  fun nonMachinePathsFallbackToRootSchemeInsteadOfArbitraryRoutes() {
    lifecycle.currentState = Lifecycle.State.RESUMED
    AgentNotifications.receive(
      context,
      payload("unsafe", true) + ("activity_path" to "/threads/evil?token=1")
    )
    val card = manager.activeNotifications.single().notification
    assertEquals("queryone://", shadowOf(card.contentIntent).savedIntent.dataString)
  }

  @Test
  fun foregroundSuppressesActiveThreadAlertsButAllowsOtherThreads() {
    lifecycle.currentState = Lifecycle.State.RESUMED
    AgentNotifications.receive(context, payload("same-thread", false))
    assertTrue(manager.activeNotifications.isEmpty())

    AgentNotifications.setThreadOnScreen("/m/$machineId/s/other-thread")
    AgentNotifications.receive(context, payload("other-thread", false))
    assertEquals(1, manager.activeNotifications.count { it.tag.startsWith(AgentNotifications.ALERT_TAG) })
  }

  @Test
  fun alertDedupConsumesRetriesAndAccountChangeClearsOldNotifications() {
    val msg = payload("dedup-1", true)
    AgentNotifications.receive(context, msg)
    AgentNotifications.receive(context, msg)
    assertEquals(1, manager.activeNotifications.count { it.tag.startsWith(AgentNotifications.ALERT_TAG) })

    AgentNotifications.configure(context, deviceId, "b".repeat(64), "queryone", true)
    assertTrue(manager.activeNotifications.isEmpty())
    AgentNotifications.receive(context, msg)
    assertTrue(manager.activeNotifications.isEmpty())
  }

  @Test
  fun multipleAgentsFormatLiveChipAndFinishedCardStaysPromotedOnApi36() {
    lifecycle.currentState = Lifecycle.State.RESUMED
    val multi = payload("multi", true) + mapOf(
      "activity_line_0" to "Working\tBuild APK\tcursor-byok",
      "activity_line_1" to "Done\tRun relay tests\tcursor-byok",
      "activity_phase" to "running",
      "activity_active_count" to "2",
    )
    AgentNotifications.receive(context, multi)
    val liveCard = manager.activeNotifications.single().notification
    assertEquals("2 live", liveCard.extras.getString(NotificationCompat.EXTRA_SHORT_CRITICAL_TEXT))
    assertEquals("2 working", liveCard.extras.getCharSequence(Notification.EXTRA_TITLE).toString())

    AgentNotifications.receive(
      context,
      multi + mapOf(
        "active" to "false",
        "activity_phase" to "completed",
        "activity_active_count" to "0",
        "activity_line_0" to "Done\tBuild APK\tcursor-byok",
        "activity_expires_at" to (System.currentTimeMillis() + 900_000).toString(),
      )
    )
    val doneCard = manager.activeNotifications.single().notification
    val promoted = Build.VERSION.SDK_INT >= 36
    assertEquals(promoted, NotificationCompat.isRequestPromotedOngoing(doneCard))
    assertEquals(if (promoted) "Done" else null, doneCard.extras.getString(NotificationCompat.EXTRA_SHORT_CRITICAL_TEXT))
  }

  @Test
  fun keepAliveNormalizesSseFallbackAndRejectsForeignDevicePayloads() {
    val cfg = KeepAliveConfig("https://remote.queryone.casa", "tok", deviceId, accountHash)
    val ssePayload = mapOf(
      "t3_kind" to "agent_activity",
      "device_id" to "sse",
      "user_hash" to AgentNotifications.computeUserHash(accountHash, "sse"),
      "updated_at" to System.currentTimeMillis().toString(),
    )
    val normalized = RelayKeepAliveService.normalizeForDevice(ssePayload, cfg)
    assertNotNull(normalized)
    assertEquals(deviceId, normalized!!["device_id"])
    assertEquals(AgentNotifications.computeUserHash(accountHash, deviceId), normalized["user_hash"])

    val foreign = ssePayload + ("device_id" to "other-phone")
    assertNull(RelayKeepAliveService.normalizeForDevice(foreign, cfg))

    val parsed = RelayKeepAliveService.parseFlatStringMap("""{"t3_kind":"agent_activity","active":"true"}""")
    assertEquals("agent_activity", parsed?.get("t3_kind"))
    assertEquals("true", parsed?.get("active"))
  }

  @Test
  fun portraitQrScanIntentLocksOrientationToPortraitCaptureActivity() {
    val intent = QueryOneNativePlugin.createPortraitScanIntent(context)
    assertEquals(PortraitCaptureActivity::class.java.name, intent.component?.className)
    assertTrue(intent.getBooleanExtra("SCAN_ORIENTATION_LOCKED", false))
    assertEquals("QR_CODE", intent.getStringExtra("SCAN_FORMATS"))
  }
}
