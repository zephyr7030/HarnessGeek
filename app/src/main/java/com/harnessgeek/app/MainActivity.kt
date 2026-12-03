package com.harnessgeek.app

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider

class MainActivity : ComponentActivity() {
    private val graph get() = (application as RootApplication).graph

    private val factory = object : ViewModelProvider.Factory {
        @Suppress("UNCHECKED_CAST")
        override fun <T : ViewModel> create(modelClass: Class<T>): T = when (modelClass) {
            RootViewModel::class.java -> RootViewModel(graph.connection)
            ChatViewModel::class.java -> ChatViewModel(graph.connection, AttachmentReader(application.contentResolver))
            SettingsViewModel::class.java -> SettingsViewModel(graph.connection)
            else -> throw IllegalArgumentException(modelClass.name)
        } as T
    }

    private val root: RootViewModel by viewModels { factory }
    private val chat: ChatViewModel by viewModels { factory }
    private val settings: SettingsViewModel by viewModels { factory }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent { RootUi(root, chat, settings, graph) }
    }

    override fun onStart() {
        super.onStart()
        graph.connection.activityVisibilityChanged(started = true)
    }

    override fun onStop() {
        super.onStop()
        graph.connection.activityVisibilityChanged(started = false)
    }
}
