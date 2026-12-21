package com.queryone.remote

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.os.Build
import android.provider.Settings
import androidx.activity.result.ActivityResult
import androidx.core.app.NotificationManagerCompat
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import com.getcapacitor.JSObject
import com.getcapacitor.PermissionState
import com.getcapacitor.Plugin
import com.getcapacitor.PluginCall
import com.getcapacitor.PluginMethod
import com.getcapacitor.annotation.ActivityCallback
import com.getcapacitor.annotation.CapacitorPlugin
import com.getcapacitor.annotation.Permission
import com.getcapacitor.annotation.PermissionCallback
import com.google.firebase.FirebaseApp
import com.google.firebase.messaging.FirebaseMessaging
import com.journeyapps.barcodescanner.ScanIntentResult
import com.journeyapps.barcodescanner.ScanOptions
import java.lang.ref.WeakReference

@CapacitorPlugin(
  name = "QueryOneNative",
  permissions = [
    Permission(
      alias = "notifications",
      strings = [Manifest.permission.POST_NOTIFICATIONS]
    )
  ]
)
class QueryOneNativePlugin : Plugin() {
  private val securePrefs: SharedPreferences by lazy { openSecurePrefs(context) }

  override fun load() {
    super.load()
    activeInstance = WeakReference(this)
  }

  override fun handleOnDestroy() {
    if (activeInstance.get() === this) {
      activeInstance = WeakReference(null)
    }
    super.handleOnDestroy()
  }

  @PluginMethod
  fun secureGet(call: PluginCall) {
    val key = call.getString("key")
    if (key.isNullOrBlank()) {
      call.reject("key is required")
      return
    }
    val res = JSObject()
    res.put("value", securePrefs.getString(key, null))
    call.resolve(res)
  }

  @PluginMethod
  fun secureSet(call: PluginCall) {
    val key = call.getString("key")
    val value = call.getString("value")
    if (key.isNullOrBlank() || value == null) {
      call.reject("key and value are required")
      return
    }
    securePrefs.edit().putString(key, value).apply()
    call.resolve()
  }

  @PluginMethod
  fun secureRemove(call: PluginCall) {
    val key = call.getString("key")
    if (key.isNullOrBlank()) {
      call.reject("key is required")
      return
    }
    securePrefs.edit().remove(key).apply()
    call.resolve()
  }

  @PluginMethod
  fun scanQrCode(call: PluginCall) {
    val currentActivity = activity
    if (currentActivity == null) {
      call.reject("Activity unavailable")
      return
    }
    val intent = createPortraitScanIntent(currentActivity)
    startActivityForResult(call, intent, "handleQrScanResult")
  }

  @ActivityCallback
  private fun handleQrScanResult(call: PluginCall?, result: ActivityResult) {
    val activeCall = call ?: return
    val parsed = ScanIntentResult.parseActivityResult(result.resultCode, result.data)
    val res = JSObject()
    res.put("text", parsed?.contents)
    activeCall.resolve(res)
  }

  @PluginMethod
  fun getPushInfo(call: PluginCall) {
    val ctx = context
    val versionName = try {
      ctx.packageManager.getPackageInfo(ctx.packageName, 0).versionName ?: "1.0.0"
    } catch (_: Throwable) {
      "1.0.0"
    }
    val granted = NotificationManagerCompat.from(ctx).areNotificationsEnabled()

    fun resolveWithToken(token: String?) {
      val res = JSObject()
      res.put("platform", "android")
      res.put("osVersion", Build.VERSION.SDK_INT)
      res.put("appVersion", versionName)
      res.put("bundleId", ctx.packageName)
      res.put("pushToken", token)
      res.put("apsEnvironment", JSObject.NULL)
      res.put("permissionGranted", granted)
      res.put("supportsLiveUpdateSettings", Build.VERSION.SDK_INT >= 36)
      call.resolve(res)
    }

    val hasFirebase = try {
      FirebaseApp.getApps(ctx).isNotEmpty()
    } catch (_: Throwable) {
      false
    }
    if (!hasFirebase) {
      resolveWithToken(AgentNotifications.cachedPushToken(ctx))
      return
    }
    try {
      FirebaseMessaging.getInstance().token
        .addOnSuccessListener { token ->
          if (!token.isNullOrBlank()) {
            AgentNotifications.savePushToken(ctx, token)
            resolveWithToken(token)
          } else {
            resolveWithToken(AgentNotifications.cachedPushToken(ctx))
          }
        }
        .addOnFailureListener {
          resolveWithToken(AgentNotifications.cachedPushToken(ctx))
        }
    } catch (_: Throwable) {
      resolveWithToken(AgentNotifications.cachedPushToken(ctx))
    }
  }

  @PluginMethod
  fun requestNotificationPermission(call: PluginCall) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
      val res = JSObject()
      res.put("granted", NotificationManagerCompat.from(context).areNotificationsEnabled())
      call.resolve(res)
      return
    }
    if (getPermissionState("notifications") == PermissionState.GRANTED) {
      val res = JSObject()
      res.put("granted", true)
      call.resolve(res)
      return
    }
    requestPermissionForAlias("notifications", call, "handleNotificationPermission")
  }

  @PermissionCallback
  private fun handleNotificationPermission(call: PluginCall) {
    val granted = getPermissionState("notifications") == PermissionState.GRANTED ||
      NotificationManagerCompat.from(context).areNotificationsEnabled()
    val res = JSObject()
    res.put("granted", granted)
    call.resolve(res)
  }

  @PluginMethod
  fun configureAgentNotifications(call: PluginCall) {
    val deviceId = call.getString("deviceId").orEmpty()
    val accountHash = call.getString("accountHash").orEmpty()
    val scheme = call.getString("scheme") ?: "queryone"
    val ongoingEnabled = call.getBoolean("ongoingEnabled", true) ?: true
    if (deviceId.isBlank() || accountHash.isBlank()) {
      call.reject("deviceId and accountHash are required")
      return
    }
    AgentNotifications.configure(context, deviceId, accountHash, scheme, ongoingEnabled)
    call.resolve()
  }

  @PluginMethod
  fun clearAgentNotifications(call: PluginCall) {
    AgentNotifications.clear(context)
    call.resolve()
  }

  @PluginMethod
  fun setThreadOnScreen(call: PluginCall) {
    AgentNotifications.setThreadOnScreen(call.getString("path"))
    call.resolve()
  }

  @PluginMethod
  fun openLiveUpdateSettings(call: PluginCall) {
    val opened = if (Build.VERSION.SDK_INT < 36) {
      false
    } else {
      try {
        context.startActivity(
          Intent(Settings.ACTION_APP_NOTIFICATION_PROMOTION_SETTINGS)
            .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
        true
      } catch (_: ActivityNotFoundException) {
        false
      }
    }
    val res = JSObject()
    res.put("opened", opened)
    call.resolve(res)
  }

  @PluginMethod
  fun setKeepAliveService(call: PluginCall) {
    val enabled = call.getBoolean("enabled", false) ?: false
    val relayUrl = call.getString("relayUrl").orEmpty()
    val bearerToken = call.getString("bearerToken").orEmpty()
    val deviceId = call.getString("deviceId").orEmpty()
    val accountHash = call.getString("accountHash").orEmpty()
    val config = if (enabled) {
      KeepAliveConfig(
        relayUrl = relayUrl,
        bearerToken = bearerToken,
        deviceId = deviceId,
        accountHash = accountHash
      )
    } else {
      null
    }
    RelayKeepAliveService.configure(context, enabled, config)
    call.resolve()
  }

  @PluginMethod
  fun getInitialDeepLink(call: PluginCall) {
    val res = JSObject()
    res.put("url", MainActivity.consumeInitialDeepLink())
    call.resolve(res)
  }

  @PluginMethod
  fun setSystemBarsTheme(call: PluginCall) {
    val dark = call.getBoolean("dark", false) ?: false
    val main = activity as? MainActivity
    main?.runOnUiThread {
      main.applySystemBarAppearance(dark)
    }
    call.resolve()
  }

  private fun notifyDeepLink(url: String) {
    val payload = JSObject()
    payload.put("url", url)
    notifyListeners("deepLink", payload, true)
  }

  private fun notifyPushToken(token: String) {
    val payload = JSObject()
    payload.put("token", token)
    notifyListeners("pushToken", payload, true)
  }

  companion object {
    @Volatile private var activeInstance: WeakReference<QueryOneNativePlugin> = WeakReference(null)

    internal fun createPortraitScanIntent(context: Context): Intent {
      val options = ScanOptions().apply {
        setCaptureActivity(PortraitCaptureActivity::class.java)
        setDesiredBarcodeFormats(ScanOptions.QR_CODE)
        setOrientationLocked(true)
        setBeepEnabled(false)
        setPrompt("对准桌面端配对二维码")
      }
      return options.createScanIntent(context)
    }

    fun emitDeepLink(url: String): Boolean {
      val plugin = activeInstance.get() ?: return false
      plugin.notifyDeepLink(url)
      return true
    }

    fun emitPushToken(token: String) {
      activeInstance.get()?.notifyPushToken(token)
    }

    private fun openSecurePrefs(context: Context): SharedPreferences = try {
      val masterKey = MasterKey.Builder(context)
        .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
        .build()
      EncryptedSharedPreferences.create(
        context,
        "queryone_secure_store",
        masterKey,
        EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
        EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM
      )
    } catch (_: Throwable) {
      context.getSharedPreferences("queryone_secure_store_fallback", Context.MODE_PRIVATE)
    }
  }
}
