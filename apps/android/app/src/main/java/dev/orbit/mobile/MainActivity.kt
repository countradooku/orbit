package dev.orbit.mobile

import android.content.pm.ApplicationInfo
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import uniffi.orbit_mobile.ConnectionPhase
import uniffi.orbit_mobile.ThreadRow

class MainActivity : ComponentActivity() {
    private val model: AppViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        ProcessLifecycleOwner.get().lifecycle.addObserver(object : DefaultLifecycleObserver {
            override fun onStart(owner: LifecycleOwner) { model.resume() }
            override fun onStop(owner: LifecycleOwner) { model.suspend() }
        })
        // Debug builds pair at once with `adb shell am start -n
        // dev.orbit.mobile/.MainActivity -e pairLink 'orbit://pair?…'`.
        val debuggable = applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0
        val pairLink = intent.getStringExtra("pairLink")?.takeIf { debuggable }
        setContent {
            OrbitTheme {
                LaunchedEffect(Unit) { model.start(pairLink) }
                Root(model)
            }
        }
    }
}

@Composable
fun OrbitTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val context = LocalContext.current
    val colors = when {
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S -> if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        dark -> darkColorScheme()
        else -> lightColorScheme()
    }
    MaterialTheme(colorScheme = colors, content = content)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Root(model: AppViewModel) {
    val paired = model.connection.hostId != null || model.hosts.isNotEmpty()
    Scaffold(
        topBar = { TopAppBar(title = { Text(model.currentHost?.name ?: "Orbit") }) },
    ) { padding ->
        Box(Modifier.padding(padding).fillMaxSize()) {
            if (paired) Connected(model) else Pair(model)
        }
    }
}

@Composable
fun Pair(model: AppViewModel) {
    var address by remember { mutableStateOf("") }
    var code by remember { mutableStateOf("") }
    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text("Pair with a computer", style = MaterialTheme.typography.titleMedium)
        Text(
            "On the computer, open Orbit › Settings › Hosts › Share this computer, then type its address and code here.",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        OutlinedTextField(address, { address = it }, label = { Text("Address or pairing link") }, singleLine = true, modifier = Modifier.fillMaxWidth())
        OutlinedTextField(code, { code = it }, label = { Text("Code, like ABCD-EFGH") }, singleLine = true, modifier = Modifier.fillMaxWidth())
        model.pairingDigits?.let {
            Text("Check the computer shows the same number", style = MaterialTheme.typography.labelLarge)
            Text(it, style = MaterialTheme.typography.displaySmall)
        }
        model.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        Button(onClick = { model.pair(address, code) }, enabled = !model.pairing && address.isNotBlank()) {
            if (model.pairing) {
                CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                Spacer(Modifier.width(8.dp))
                Text("Waiting for the computer…")
            } else {
                Text("Pair")
            }
        }
    }
}

/** The placeholder home until M2: the connection and the thread list. */
@Composable
fun Connected(model: AppViewModel) {
    LazyColumn(Modifier.fillMaxSize()) {
        item { ConnectionCard(model) }
        val groups = model.threads.groupBy { it.section }
        groups.forEach { (section, rows) ->
            item(key = "section-$section") {
                Text(
                    ThreadListState.title(section),
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.padding(start = 16.dp, top = 16.dp, bottom = 4.dp),
                )
            }
            items(rows, key = { it.id.toString() }) { row ->
                ThreadItem(row)
                HorizontalDivider()
            }
        }
        if (model.threads.isEmpty()) {
            item { Text("No threads on this computer yet.", Modifier.padding(16.dp), color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
    }
}

@Composable
fun ConnectionCard(model: AppViewModel) {
    val (label, color) = when (model.connection.phase) {
        ConnectionPhase.CONNECTED -> "Connected" to Color(0xFF2E9E44)
        ConnectionPhase.CONNECTING -> "Connecting…" to Color(0xFFE09B00)
        ConnectionPhase.DISCONNECTED -> "Not connected" to MaterialTheme.colorScheme.error
        ConnectionPhase.OFFLINE -> "Offline" to MaterialTheme.colorScheme.outline
    }
    val detail = when {
        model.connection.reason.isNotEmpty() -> model.connection.reason
        model.fromCache -> "Showing the last-known state"
        model.pingMs != null -> "${model.pingMs} ms round trip"
        else -> null
    }
    Row(
        Modifier.fillMaxWidth().padding(16.dp).semantics { contentDescription = "Connection: $label" },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(10.dp).background(color, CircleShape))
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(label, style = MaterialTheme.typography.titleMedium)
            detail?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
        when (model.connection.phase) {
            ConnectionPhase.CONNECTED -> OutlinedButton(onClick = model::ping) { Text("Ping") }
            ConnectionPhase.DISCONNECTED -> OutlinedButton(onClick = { model.reconnectNow() }) { Text("Retry") }
            else -> {}
        }
    }
}

@Composable
fun ThreadItem(row: ThreadRow) {
    ListItem(
        supportingContent = { Text(row.statusLabel) },
        trailingContent = if (row.pending > 0u) {
            { Text("${row.pending}", style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.tertiary) }
        } else {
            null
        },
    ) {
        Text(row.title, fontWeight = if (row.unread) FontWeight.SemiBold else FontWeight.Normal)
    }
}
