package io.actrium.app.home

import android.graphics.Color
import android.os.Bundle
import android.text.InputType
import android.util.TypedValue
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.viewModels
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import io.actrium.app.core.actr.ActrPackageVerifier
import io.actrium.app.core.actr.RealmFrontResolver
import io.actrium.app.core.actr.RealmJoinService
import io.actrium.app.core.log.AppLog
import io.actrium.app.databinding.ActivityHomeBinding
import kotlinx.coroutines.launch

/**
 * Native shell home page — a dumb View.
 *
 * All navigation decisions live in [HomeNavigationStateMachine] (pure Kotlin),
 * hosted by [HomeViewModel]. This class only:
 *  - forwards address-bar submissions and invite-sheet redemptions,
 *  - renders [HomeUiState] into the address bar,
 *  - performs one-shot [HomeEffect]s as dialogs (single instance each, so a
 *    duplicate event replaces the dialog instead of stacking).
 *
 * The content area stays reserved for the guest (KeelHost step): verification
 * details go to the logs, failures go to a modal alert (macOS
 * presentRealmLinkError), never into the content area.
 */
class HomeActivity : AppCompatActivity() {

    private lateinit var binding: ActivityHomeBinding
    private val viewModel: HomeViewModel by viewModels {
        HomeViewModelFactory(
            realmResolver = RealmFrontResolver(applicationContext),
            joinService = RealmJoinService(applicationContext),
            verifier = ActrPackageVerifier(applicationContext),
        )
    }
    private var inviteDialog: AlertDialog? = null
    private var errorDialog: AlertDialog? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        binding = ActivityHomeBinding.inflate(layoutInflater)
        setContentView(binding.root)

        binding.ivBack.setOnClickListener { onBackRequested() }
        binding.ivTabs.setOnClickListener {
            AppLog.i(TAG) { "TODO: show tab overview" }
        }
        binding.ivStar.setOnClickListener { toggleFavorite() }
        binding.etAddress.setOnEditorActionListener { _, actionId, _ ->
            if (actionId == EditorInfo.IME_ACTION_GO) {
                viewModel.submit(binding.etAddress.text.toString())
                true
            } else {
                false
            }
        }

        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                launch {
                    viewModel.state.collect { state ->
                        if (binding.etAddress.text.toString() != state.addressBarText) {
                            binding.etAddress.setText(state.addressBarText)
                            binding.etAddress.setSelection(state.addressBarText.length)
                        }
                    }
                }
                launch { viewModel.effects.collect(::performEffect) }
            }
        }
    }

    override fun onDestroy() {
        inviteDialog?.dismiss()
        inviteDialog = null
        errorDialog?.dismiss()
        errorDialog = null
        super.onDestroy()
    }

    private fun performEffect(effect: HomeEffect) {
        when (effect) {
            is HomeEffect.ShowError -> presentError(effect.content.title, effect.content.message)
            is HomeEffect.ShowInvitePrompt -> promptInviteCode(effect.address, effect.domain)
        }
    }

    /**
     * The invite-code sheet (macOS InviteCodeRedeemSheet): shows the source
     * domain (trust root) and target address, takes the invite code, and on
     * Redeem re-runs the whole navigation with the code as an explicit invite.
     */
    private fun promptInviteCode(address: String, domain: String) {
        if (isFinishing || isDestroyed) return
        inviteDialog?.dismiss()

        val padding = TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP, 20f, resources.displayMetrics,
        ).toInt()
        // macOS uses system semantic colors (default / .secondary); resolve
        // theme attributes through obtainStyledAttributes, which follows the
        // full attribute chain to the final color in both light and dark mode.
        fun themeColor(attr: Int): Int {
            val a = obtainStyledAttributes(intArrayOf(attr))
            return try {
                a.getColor(0, Color.BLACK)
            } finally {
                a.recycle()
            }
        }
        val secondaryText = themeColor(android.R.attr.textColorSecondary)
        fun label(text: String) = TextView(this).apply {
            this.text = text
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setTextColor(secondaryText)
        }
        // Body text keeps the TextView default (theme textColorPrimary) so it
        // can never end up invisible against the dialog background.
        fun value(text: String, mono: Boolean = false) = TextView(this).apply {
            this.text = text
            setTextSize(TypedValue.COMPLEX_UNIT_SP, if (mono) 12f else 16f)
            if (mono) typeface = android.graphics.Typeface.MONOSPACE
            setTextIsSelectable(true)
        }
        val input = EditText(this).apply {
            hint = "Enter invite code"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            typeface = android.graphics.Typeface.MONOSPACE
        }
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(padding, padding / 2, padding, 0)
            addView(label("Source Domain"))
            addView(value(domain.ifEmpty { "unknown" }))
            addView(label("Target Address").apply { setPadding(0, padding / 2, 0, 0) })
            addView(value(address, mono = true))
            addView(label("Invite Code").apply { setPadding(0, padding / 2, 0, 0) })
            addView(
                input,
                ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT),
            )
            addView(TextView(this@HomeActivity).apply {
                text = "Opening this address requires an invite code. After you choose " +
                    "Redeem, Actrium verifies the invite and continues opening."
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                setTextColor(secondaryText)
                setPadding(0, padding / 2, 0, 0)
            })
        }
        val dialog = AlertDialog.Builder(this)
            .setTitle("Invite Code Redemption")
            .setView(container)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Redeem", null)
            .create()
        dialog.setOnShowListener {
            // Keep the dialog open when the code is empty (macOS disables Redeem).
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val code = input.text.toString().trim()
                if (code.isEmpty()) return@setOnClickListener
                dialog.dismiss()
                viewModel.redeemInvite(address, code)
            }
        }
        dialog.setOnDismissListener { inviteDialog = null }
        inviteDialog = dialog
        dialog.show()
    }

    /** Modal error alert (macOS presentRealmLinkMessage): the content area
     *  is never used for errors. Single instance: a newer error replaces the
     *  one on screen instead of stacking. */
    private fun presentError(title: String, message: String) {
        if (isFinishing || isDestroyed) return
        errorDialog?.dismiss()
        val dialog = AlertDialog.Builder(this)
            .setTitle(title)
            .setMessage(message)
            .setPositiveButton("OK", null)
            .create()
        dialog.setOnDismissListener { if (errorDialog === dialog) errorDialog = null }
        errorDialog = dialog
        dialog.show()
    }

    private var isFavorite = false

    private fun toggleFavorite() {
        // No bookmark model exists yet; local UI state only until one does.
        isFavorite = !isFavorite
        binding.ivStar.setColorFilter(
            Color.parseColor(if (isFavorite) "#FFD60A" else "#8E8E93"),
        )
    }

    private fun onBackRequested() {
        // Placeholder until guest content provides in-page navigation.
        finish()
    }

    companion object {
        private const val TAG = "HomeActivity"
    }
}
