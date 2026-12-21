package com.queryone.remote

import android.content.Intent
import android.content.res.Configuration
import android.graphics.Color
import android.os.Bundle
import android.view.View
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.getcapacitor.BridgeActivity
import kotlin.math.max

class MainActivity : BridgeActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    registerPlugin(QueryOneNativePlugin::class.java)
    captureDeepLink(intent, dispatchLive = false)
    super.onCreate(savedInstanceState)

    configureWebView()
    configureEdgeToEdgeInsets()
    val systemDark =
      (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
        Configuration.UI_MODE_NIGHT_YES
    applySystemBarAppearance(systemDark)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    captureDeepLink(intent, dispatchLive = true)
  }

  private fun configureWebView() {
    bridge?.webView?.let { webView ->
      webView.settings.apply {
        setSupportZoom(false)
        builtInZoomControls = false
        displayZoomControls = false
        useWideViewPort = true
        loadWithOverviewMode = true
        textZoom = 100
      }
      webView.overScrollMode = View.OVER_SCROLL_NEVER
    }
  }

  private fun configureEdgeToEdgeInsets() {
    val contentView = findViewById<View>(android.R.id.content) ?: return
    ViewCompat.setOnApplyWindowInsetsListener(contentView) { view, windowInsets ->
      val bars = windowInsets.getInsets(
        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
      )
      val ime = windowInsets.getInsets(WindowInsetsCompat.Type.ime())
      view.setPadding(
        bars.left,
        bars.top,
        bars.right,
        max(bars.bottom, ime.bottom)
      )
      WindowInsetsCompat.CONSUMED
    }
    ViewCompat.requestApplyInsets(contentView)
  }

  internal fun applySystemBarAppearance(dark: Boolean) {
    val bgColor = if (dark) Color.parseColor("#0A0A0A") else Color.parseColor("#FBFBFC")
    findViewById<View>(android.R.id.content)?.setBackgroundColor(bgColor)
    window.decorView.setBackgroundColor(bgColor)
    WindowCompat.getInsetsController(window, window.decorView)?.apply {
      isAppearanceLightStatusBars = !dark
      isAppearanceLightNavigationBars = !dark
    }
  }

  companion object {
    @Volatile private var pendingDeepLink: String? = null

    fun consumeInitialDeepLink(): String? {
      val current = pendingDeepLink
      pendingDeepLink = null
      return current
    }

    private fun captureDeepLink(intent: Intent?, dispatchLive: Boolean) {
      val url = intent?.dataString ?: return
      if (!url.startsWith("queryone://")) return
      if (dispatchLive && QueryOneNativePlugin.emitDeepLink(url)) {
        pendingDeepLink = null
      } else {
        pendingDeepLink = url
      }
    }
  }
}
