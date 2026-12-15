package com.c8.fleet

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.graphics.Path
import android.os.Build
import android.os.Bundle
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo

/**
 * Lets the paired computer touch this phone: taps, swipes, Back/Home/Recents and typing.
 * Android only allows this through an accessibility service, which the user switches on once in Settings.
 * It does nothing unless a computer is connected through screen sharing.
 */
/** Opens Android's Accessibility list with Fleet highlighted where the Settings app supports it (apps may not open Fleet's own page directly). */
fun openFleetAccess(c: android.content.Context) {
  val comp = android.content.ComponentName(c, FleetAccess::class.java).flattenToString()
  val args = android.os.Bundle().apply { putString("preference_key", comp) }
  val tries = listOf(
    android.content.Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS)
      .putExtra(":settings:fragment_args_key", comp)
      .putExtra(":settings:show_fragment_args", args),
    android.content.Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS),
  )
  for (i in tries) {
    try { c.startActivity(i.addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK)); return } catch (e: Exception) {}
  }
}

class FleetAccess : AccessibilityService() {
  companion object {
    @Volatile var inst: FleetAccess? = null
  }

  override fun onServiceConnected() { inst = this }
  override fun onUnbind(intent: android.content.Intent?): Boolean { inst = null; return super.onUnbind(intent) }
  override fun onDestroy() { inst = null; super.onDestroy() }
  override fun onAccessibilityEvent(e: AccessibilityEvent?) {}
  override fun onInterrupt() {}

  private fun stroke(path: Path, ms: Long) {
    val g = GestureDescription.Builder().addStroke(GestureDescription.StrokeDescription(path, 0, maxOf(1L, ms))).build()
    dispatchGesture(g, null, null)
  }

  fun tap(x: Float, y: Float, ms: Long) { stroke(Path().apply { moveTo(x, y) }, ms) }

  fun swipe(x1: Float, y1: Float, x2: Float, y2: Float, ms: Long) { stroke(Path().apply { moveTo(x1, y1); lineTo(x2, y2) }, ms) }

  fun key(name: String) {
    val a = when (name) {
      "back" -> GLOBAL_ACTION_BACK
      "home" -> GLOBAL_ACTION_HOME
      "recents" -> GLOBAL_ACTION_RECENTS
      "notifications" -> GLOBAL_ACTION_NOTIFICATIONS
      "quick" -> GLOBAL_ACTION_QUICK_SETTINGS
      "power" -> GLOBAL_ACTION_POWER_DIALOG
      "lock" -> if (Build.VERSION.SDK_INT >= 28) GLOBAL_ACTION_LOCK_SCREEN else return
      "screenshot" -> if (Build.VERSION.SDK_INT >= 28) GLOBAL_ACTION_TAKE_SCREENSHOT else return
      else -> return
    }
    performGlobalAction(a)
  }

  private fun field(): AccessibilityNodeInfo? = rootInActiveWindow?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)

  private fun current(n: AccessibilityNodeInfo): String {
    if (Build.VERSION.SDK_INT >= 26 && n.isShowingHintText) return ""
    return n.text?.toString() ?: ""
  }

  private fun put(n: AccessibilityNodeInfo, s: String) {
    val b = Bundle().apply { putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, s) }
    n.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, b)
    val sel = Bundle().apply {
      putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, s.length)
      putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, s.length)
    }
    n.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, sel)
  }

  fun typeText(t: String) { val n = field() ?: return; put(n, current(n) + t) }

  fun backspace() { val n = field() ?: return; val c = current(n); if (c.isNotEmpty()) put(n, c.dropLast(1)) }

  fun enter() {
    val n = field() ?: return
    if (Build.VERSION.SDK_INT >= 30) n.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
    else put(n, current(n) + "\n")
  }
}
