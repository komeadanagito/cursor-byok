package com.queryone.remote

import android.content.Intent
import android.os.Bundle
import com.getcapacitor.BridgeActivity

class MainActivity : BridgeActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    registerPlugin(QueryOneNativePlugin::class.java)
    captureDeepLink(intent, dispatchLive = false)
    super.onCreate(savedInstanceState)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    captureDeepLink(intent, dispatchLive = true)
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
