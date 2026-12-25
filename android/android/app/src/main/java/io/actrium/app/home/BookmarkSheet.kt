package io.actrium.app.home

import android.content.Context
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.text.InputType
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import com.google.android.material.bottomsheet.BottomSheetBehavior
import com.google.android.material.bottomsheet.BottomSheetDialog
import io.actrium.app.R

/**
 * The add-bookmark form, presented as a bottom sheet: an X close icon, the
 * title and Save across the top, then the site icon, its name and its
 * address. The name field takes focus on arrival so the keyboard is already
 * up, matching the iOS sheet. Save hands the edited title and address back
 * to the caller.
 */
class BookmarkSheet(
    context: Context,
    private val initialTitle: String,
    private val initialAddress: String,
    private val onSave: (String, String) -> Unit,
) : BottomSheetDialog(context, R.style.BookmarkSheetDialogTheme) {

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val root = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(14), dp(16), dp(24))
            setBackgroundColor(Color.WHITE)
        }

        val etName = field("Name", initialTitle, InputType.TYPE_CLASS_TEXT)
        val etAddress = field("Address", initialAddress, InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI)

        // Top bar: close icon / title / Save.
        val topBar = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val close = ImageView(context).apply {
            setImageResource(R.drawable.ic_close)
            setColorFilter(Color.parseColor("#1D1D1F"))
            setPadding(dp(4), dp(4), dp(4), dp(4))
            contentDescription = "Close"
            setOnClickListener { dismiss() }
        }
        topBar.addView(close, LinearLayout.LayoutParams(dp(28), dp(28)))
        val title = TextView(context).apply {
            text = "Add Bookmark"
            gravity = Gravity.CENTER
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
            setTypeface(Typeface.DEFAULT, Typeface.BOLD)
            setTextColor(Color.parseColor("#1D1D1F"))
        }
        topBar.addView(title, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        val save = TextView(context).apply {
            text = "Save"
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
            setTypeface(Typeface.DEFAULT, Typeface.BOLD)
            setTextColor(Color.parseColor("#007AFF"))
            setPadding(dp(8), dp(4), 0, dp(4))
            setOnClickListener {
                val trimmedTitle = etName.text.toString().trim()
                val trimmedAddress = etAddress.text.toString().trim()
                if (trimmedAddress.isNotEmpty()) {
                    onSave(trimmedTitle, trimmedAddress)
                    dismiss()
                }
            }
        }
        topBar.addView(save, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        root.addView(topBar)

        // Site icon on a light plate.
        val icon = ImageView(context).apply {
            scaleType = ImageView.ScaleType.FIT_CENTER
        }
        val plate = FrameLayout(context).apply {
            background = rounded(Color.parseColor("#E5E5EA"), 14f)
        }
        plate.addView(icon, FrameLayout.LayoutParams(dp(34), dp(34), Gravity.CENTER))
        root.addView(
            plate,
            LinearLayout.LayoutParams(dp(64), dp(64)).apply {
                gravity = Gravity.CENTER_HORIZONTAL
                topMargin = dp(16)
            },
        )
        FaviconLoader.load(initialAddress) { bitmap ->
            if (bitmap != null) {
                icon.setImageBitmap(bitmap)
                if (!FaviconLoader.hasTransparentBackground(bitmap)) {
                    plate.background = null
                }
            }
        }

        root.addView(etName, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(48)).apply { topMargin = dp(16) })
        root.addView(etAddress, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(48)).apply { topMargin = dp(10) })

        setContentView(root)

        // The app runs on an AppCompat theme, which leaves Material's fallback
        // dialog theme in charge: the sheet then wraps its content instead of
        // filling the window. Pin it to the window so the form reads full width.
        findViewById<View>(com.google.android.material.R.id.design_bottom_sheet)?.let { sheet ->
            sheet.layoutParams = sheet.layoutParams.apply {
                width = ViewGroup.LayoutParams.MATCH_PARENT
                height = ViewGroup.LayoutParams.WRAP_CONTENT
            }
        }

        behavior.apply {
            state = BottomSheetBehavior.STATE_EXPANDED
            peekHeight = dp(340)
            isHideable = true
        }

        // Active on arrival: the name field takes focus and the keyboard
        // comes up without an extra tap.
        setOnShowListener {
            etName.requestFocus()
            window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE)
        }
    }

    private fun field(hint: String, initial: String, inputType: Int): EditText = EditText(context).apply {
        this.hint = hint
        setText(initial)
        this.inputType = inputType
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
        setTextColor(Color.parseColor("#1D1D1F"))
        setHintTextColor(Color.parseColor("#8A8A8E"))
        setSingleLine(true)
        setPadding(dp(14), 0, dp(14), 0)
        background = rounded(Color.parseColor("#F2F2F7"), 12f)
    }

    private fun dp(value: Int): Int =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, value.toFloat(), context.resources.displayMetrics).toInt()

    private fun rounded(color: Int, radiusDp: Float): GradientDrawable = GradientDrawable().apply {
        shape = GradientDrawable.RECTANGLE
        cornerRadius = dp(radiusDp.toInt()).toFloat()
        setColor(color)
    }
}
