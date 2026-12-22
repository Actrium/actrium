package io.actrium.app.model

enum class AppStatus {
    ALIVE,
    DEAD,
}

data class ActiveModel(
    val id: String,
    val name: String = "",
    val icon: String = "",
    var screenshot: String = "",
    val hasUnread: Boolean = false,
    val url: String = "",
    val isMarked: Boolean = false,
    var panelVisible: Boolean = false,
    val status: AppStatus = AppStatus.ALIVE
)
