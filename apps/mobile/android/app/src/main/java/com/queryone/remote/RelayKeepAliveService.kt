package com.queryone.remote

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.net.HttpURLConnection
import java.net.URL
import java.nio.charset.StandardCharsets
import java.util.concurrent.atomic.AtomicBoolean

internal data class KeepAliveConfig(
  val relayUrl: String,
  val bearerToken: String,
  val deviceId: String,
  val accountHash: String,
)

/**
 * Optional foreground service maintaining an SSE connection to `/api/mobile/events`
 * for Android devices without Google Play Services / FCM.
 */
class RelayKeepAliveService : Service() {
  private val running = AtomicBoolean(false)
  @Volatile private var worker: Thread? = null
  @Volatile private var activeConnection: HttpURLConnection? = null

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    ensureChannel()
    val notification = buildForegroundNotification()
    ServiceCompat.startForeground(
      this,
      NOTIFICATION_ID,
      notification,
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
      } else {
        0
      }
    )

    val cfg = activeConfig
    if (cfg == null || cfg.relayUrl.isBlank() || cfg.bearerToken.isBlank()) {
      stopCleanly()
      return START_NOT_STICKY
    }

    restartStream(cfg)
    return START_STICKY
  }

  override fun onDestroy() {
    running.set(false)
    activeConnection?.disconnect()
    worker?.interrupt()
    worker = null
    super.onDestroy()
  }

  private fun stopCleanly() {
    running.set(false)
    activeConnection?.disconnect()
    worker?.interrupt()
    ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    stopSelf()
  }

  private fun restartStream(cfg: KeepAliveConfig) {
    running.set(false)
    activeConnection?.disconnect()
    worker?.interrupt()

    running.set(true)
    val thread = Thread({ streamLoop(cfg) }, "QueryOne-SSE-KeepAlive")
    thread.isDaemon = true
    worker = thread
    thread.start()
  }

  private fun streamLoop(cfg: KeepAliveConfig) {
    var backoffMs = 2_000L
    val endpoint = "${cfg.relayUrl.trimEnd('/')}/api/mobile/events"
    while (running.get() && !Thread.currentThread().isInterrupted) {
      var conn: HttpURLConnection? = null
      try {
        val url = URL(endpoint)
        conn = (url.openConnection() as HttpURLConnection).apply {
          requestMethod = "GET"
          connectTimeout = 15_000
          readTimeout = 60_000
          setRequestProperty("Authorization", "Bearer ${cfg.bearerToken}")
          setRequestProperty("Accept", "text/event-stream")
          setRequestProperty("Cache-Control", "no-cache")
        }
        activeConnection = conn
        val status = conn.responseCode
        if (status == 401 || status == 403) {
          // Session revoked; stop retrying instead of draining battery.
          activeConfig = null
          stopCleanly()
          return
        }
        if (status in 200..299) {
          backoffMs = 2_000L
          BufferedReader(InputStreamReader(conn.inputStream, StandardCharsets.UTF_8)).use { reader ->
            var eventName: String? = null
            val dataBuffer = StringBuilder()
            while (running.get()) {
              val line = reader.readLine() ?: break
              when {
                line.isEmpty() -> {
                  if (dataBuffer.isNotEmpty()) {
                    handleSseEvent(eventName ?: "message", dataBuffer.toString(), cfg)
                    dataBuffer.setLength(0)
                  }
                  eventName = null
                }
                line.startsWith(":") -> {
                  // Server heartbeat comment; keep connection alive.
                }
                line.startsWith("event:") -> {
                  eventName = line.substring(6).trim()
                }
                line.startsWith("data:") -> {
                  if (dataBuffer.isNotEmpty()) dataBuffer.append('\n')
                  dataBuffer.append(line.substring(5).trimStart())
                }
              }
            }
          }
        }
      } catch (_: Throwable) {
        // Reconnect with bounded exponential backoff below.
      } finally {
        conn?.disconnect()
        if (activeConnection === conn) activeConnection = null
      }

      if (!running.get()) break
      try {
        Thread.sleep(backoffMs)
      } catch (_: InterruptedException) {
        break
      }
      backoffMs = (backoffMs * 2).coerceAtMost(30_000L)
    }
  }

  private fun handleSseEvent(eventName: String, rawJson: String, cfg: KeepAliveConfig) {
    if (eventName != "agent_activity") return
    val parsed = parseFlatStringMap(rawJson) ?: return
    val normalized = normalizeForDevice(parsed, cfg) ?: return
    AgentNotifications.receive(applicationContext, normalized)
  }

  private fun ensureChannel() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      val manager = getSystemService(NotificationManager::class.java)
      val channel = NotificationChannel(
        CHANNEL_ID,
        "Background relay connection",
        NotificationManager.IMPORTANCE_MIN
      ).apply {
        setShowBadge(false)
      }
      manager.createNotificationChannel(channel)
    }
  }

  private fun buildForegroundNotification() =
    NotificationCompat.Builder(this, CHANNEL_ID)
      .setSmallIcon(R.drawable.agent_activity_mark)
      .setContentTitle("QueryOne Remote")
      .setContentText("Background alert channel connected")
      .setOngoing(true)
      .setSilent(true)
      .setPriority(NotificationCompat.PRIORITY_MIN)
      .setContentIntent(
        packageManager.getLaunchIntentForPackage(packageName)?.let {
          PendingIntent.getActivity(
            this,
            NOTIFICATION_ID,
            it.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
          )
        }
      )
      .build()

  companion object {
    private const val CHANNEL_ID = "relay-keep-alive"
    private const val NOTIFICATION_ID = 73002

    // Keep bearer token in memory rather than Intent extras so dumpsys cannot expose it.
    @Volatile private var activeConfig: KeepAliveConfig? = null

    internal fun configure(context: Context, enabled: Boolean, config: KeepAliveConfig?) {
      if (!enabled || config == null || config.relayUrl.isBlank() || config.bearerToken.isBlank()) {
        activeConfig = null
        context.stopService(Intent(context, RelayKeepAliveService::class.java))
        return
      }
      activeConfig = config
      ContextCompat.startForegroundService(
        context,
        Intent(context, RelayKeepAliveService::class.java)
      )
    }

    internal fun parseFlatStringMap(rawJson: String): Map<String, String>? = try {
      val obj = JSONObject(rawJson)
      val out = LinkedHashMap<String, String>()
      val keys = obj.keys()
      while (keys.hasNext()) {
        val key = keys.next()
        val value = obj.opt(key)
        if (value != null && value != JSONObject.NULL) {
          out[key] = value.toString()
        }
      }
      out
    } catch (_: Throwable) {
      null
    }

    internal fun normalizeForDevice(
      data: Map<String, String>,
      cfg: KeepAliveConfig
    ): Map<String, String>? {
      val deviceId = data["device_id"] ?: return null
      if (deviceId == cfg.deviceId) return data
      if (deviceId == "sse" &&
        data["user_hash"] == AgentNotifications.computeUserHash(cfg.accountHash, "sse")
      ) {
        return data + mapOf(
          "device_id" to cfg.deviceId,
          "user_hash" to AgentNotifications.computeUserHash(cfg.accountHash, cfg.deviceId)
        )
      }
      return null
    }
  }
}
