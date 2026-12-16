package com.harnessgeek.app

import android.Manifest
import android.app.NotificationManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings as AndroidSettings
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.runtime.key
import androidx.compose.material.icons.outlined.ExpandLess
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenuAnchorType
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import java.net.URI
import androidx.compose.material3.Checkbox
import android.text.format.Formatter
import android.content.Intent
import java.io.IOException
import android.net.Uri
import androidx.annotation.StringRes
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import com.harnessgeek.ui.product.about.ProductInfo
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

data class SkillInfo(val name: String, val description: String, val builtin: Boolean, val enabled: Boolean)

data class SettingsState(
    val settings: JsonObject? = null,
    val defaults: JsonObject? = null,
    val providers: List<ProviderInfo> = emptyList(),
    val agents: List<AgentInfo> = emptyList(),
    val skills: List<SkillInfo> = emptyList(),
    val agentProblems: List<String> = emptyList(),
    val skillProblems: List<String> = emptyList(),
    /** `storage.usage`: bytes and files of each kind HarnessGeek keeps. */
    val storage: JsonObject? = null,
    val storageError: String? = null,
    val clearingStorage: String? = null,
    val loaded: Boolean = false,
    val loading: Boolean = false,
    val loadError: String? = null,
) {
    val defaultThinkingEnabled: Boolean get() = defaults?.bool("model_thinking_enabled") ?: true
}

/** A provider as its editor holds it; an empty key keeps the stored one (architecture.md §5.2). */
data class ProviderDraft(
    val original: String?,
    val name: String,
    val protocol: String,
    val baseUrl: String,
    val apiKey: String,
    val apiKeySet: Boolean,
    val models: List<ModelSpec>,
)

/** Settings, providers, agents and skills, all read from and written to the daemon. */
class SettingsViewModel(private val connection: DaemonConnection) : ViewModel() {
    private val mutableState = MutableStateFlow(SettingsState())
    val state: StateFlow<SettingsState> = mutableState.asStateFlow()

    private val mutableMessages = Channel<String>(Channel.BUFFERED)
    val messages: Flow<String> = mutableMessages.receiveAsFlow()

    /**
     * Settings and providers are each written whole, so writes go one at a time, each computed
     * from what the one before it saved: two quick changes cannot overwrite each other.
     */
    private val writes = Mutex()

    init {
        viewModelScope.launch {
            connection.generation.collect { generation ->
                if (generation > 0L) load()
            }
        }
    }

    fun ensureLoaded() {
        val current = state.value
        if (!current.loaded && !current.loading) load()
    }

    fun load() {
        viewModelScope.launch {
            writes.withLock {
                mutableState.update { it.copy(loading = true, loadError = null) }
                try {
                    val settings = connection.call("settings.get")
                    val providers = connection.call("providers.get")
                    val agents = connection.call("agents.list")
                    val skills = connection.call("skills.list")
                    mutableState.value = SettingsState(
                        settings = settings["settings"] as? JsonObject,
                        defaults = settings["defaults"] as? JsonObject,
                        providers = ChatViewModel.parseProviders(providers),
                        agents = ChatViewModel.parseAgents(agents),
                        skills = parseSkills(skills),
                        agentProblems = parseProblems(agents),
                        skillProblems = parseProblems(skills),
                        storage = state.value.storage,
                        storageError = state.value.storageError,
                        loaded = true,
                        loading = false,
                        loadError = null,
                    )
                } catch (cancelled: CancellationException) {
                    mutableState.update { it.copy(loading = false) }
                    throw cancelled
                } catch (failure: Exception) {
                    val message = failureText(failure)
                    mutableState.update { it.copy(loading = false, loadError = message) }
                    mutableMessages.trySend(message)
                }
            }
        }
    }

    internal var importingSkill by mutableStateOf(false)
        private set

    internal suspend fun readCatalogDocument(name: String, skill: Boolean): CatalogDocument {
        val operation = if (skill) "skills.read" else "agents.read"
        val reply = connection.call(operation, buildJsonObject { put("name", name) })
        return CatalogDocument(
            reply.text("text") ?: throw IOException("The definition text is missing"),
            reply.bool("builtin") ?: false,
        )
    }

    internal suspend fun saveAgent(name: String?, document: CatalogDocument?, text: String) {
        writes.withLock {
            connection.call("agents.save", buildJsonObject {
                if (name != null && document != null) put("original", buildJsonObject {
                    put("name", name)
                    put("document", buildJsonObject {
                        put("text", document.text)
                        put("builtin", document.builtin)
                    })
                })
                put("text", text)
            })
            attempt { reloadCatalog() }
        }
    }

    internal fun deleteCatalogEntry(name: String, skill: Boolean) {
        viewModelScope.launch {
            writes.withLock {
                attempt {
                    val operation = if (skill) "skills.delete" else "agents.delete"
                    connection.call(operation, buildJsonObject { put("name", name) })
                    reloadCatalog()
                }
            }
        }
    }

    internal fun importSkill(reader: AttachmentReader, uri: Uri, importedMessage: (String) -> String = { it }) {
        if (importingSkill) return
        importingSkill = true
        viewModelScope.launch {
            try {
                writes.withLock {
                    attempt {
                        val name = SkillImporter(connection, reader).install(uri)
                        reloadCatalog()
                        name?.takeIf(String::isNotBlank)?.let { mutableMessages.trySend(importedMessage(it)) }
                    }
                }
            } finally {
                importingSkill = false
            }
        }
    }

    private suspend fun reloadCatalog() {
        val agentsReply = connection.call("agents.list")
        val skillsReply = connection.call("skills.list")
        val agents = ChatViewModel.parseAgents(agentsReply)
        val skills = parseSkills(skillsReply)
        mutableState.update {
            it.copy(
                agents = agents,
                skills = skills,
                agentProblems = parseProblems(agentsReply),
                skillProblems = parseProblems(skillsReply),
            )
        }
    }

    private fun parseProblems(reply: JsonObject): List<String> =
        (reply["problems"] as? JsonArray).orEmpty().mapNotNull { element ->
            val obj = element as? JsonObject ?: return@mapNotNull null
            val path = obj.text("path")
            val message = obj.text("message") ?: obj.text("error")
            listOfNotNull(path, message).joinToString(": ").ifEmpty { null }
        }

    private fun parseSkills(reply: JsonObject): List<SkillInfo> =
        (reply["skills"] as? JsonArray).orEmpty().mapNotNull { element ->
            val value = element as? JsonObject ?: return@mapNotNull null
            SkillInfo(
                name = value.text("name") ?: return@mapNotNull null,
                description = value.text("description").orEmpty(),
                builtin = value.bool("builtin") ?: false,
                enabled = value.bool("enabled") ?: true,
            )
        }

    fun loadStorage() {
        viewModelScope.launch {
            mutableState.update { it.copy(storageError = null) }
            try {
                val usage = connection.call("storage.usage")
                mutableState.update { it.copy(storage = usage, storageError = null) }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                val message = failureText(failure)
                mutableState.update { it.copy(storageError = message) }
                mutableMessages.trySend(message)
            }
        }
    }

    /** Clears one kind; [report] gets the bytes removed and the running conversations skipped. */
    fun clearStorage(kind: String, report: (Long, Int) -> String) {
        if (state.value.clearingStorage != null) return
        mutableState.update { it.copy(clearingStorage = kind) }
        viewModelScope.launch {
            try {
                attempt {
                    val result = connection.call("storage.clear", buildJsonObject { put("kind", kind) })
                    val removed = result.obj("removed")?.long("bytes") ?: 0
                    mutableMessages.trySend(report(removed, result.long("skipped_running")?.toInt() ?: 0))
                    mutableState.update { it.copy(storage = connection.call("storage.usage"), storageError = null) }
                }
            } finally {
                mutableState.update { it.copy(clearingStorage = null) }
            }
        }
    }

    /**
     * Reads the models a provider offers from its list endpoint; an empty key uses the one stored
     * for [name]. [done] gets the models, or the failure's class and message; it runs on every
     * outcome, a lost link or a refused request included.
     */
    suspend fun fetchModels(
        protocol: String,
        baseUrl: String,
        apiKey: String,
        name: String?,
        done: (List<ModelSpec>?, String?, String?) -> Unit,
    ) {
        try {
            val result = connection.call(
                "providers.models",
                buildJsonObject {
                    put("protocol", protocol)
                    put("base_url", baseUrl)
                    if (apiKey.isNotEmpty()) put("api_key", apiKey)
                    name?.let { put("name", it) }
                },
            )
            val failure = result.obj("failure")
            if (failure != null) {
                done(null, failure.text("cause"), failure.text("message"))
                return
            }
            val defaultThinking = result.bool("default_thinking_enabled") ?: state.value.defaultThinkingEnabled
            val models = (result["models"] as? JsonArray).orEmpty().mapNotNull { element ->
                val model = element as? JsonObject ?: return@mapNotNull null
                ModelSpec(
                    name = model.text("name") ?: return@mapNotNull null,
                    vision = model.bool("vision") ?: false,
                    thinking = model.text("thinking") ?: "none",
                    contextWindow = model.long("context_window") ?: 0,
                    maxOutput = model.long("max_output") ?: 0,
                    thinkingEnabled = model.bool("thinking_enabled") ?: defaultThinking,
                )
            }.distinctBy { it.name }
            done(models, null, null)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            done(null, null, failureText(failure))
        }
    }

    /** Writes the whole settings object with [changes] applied; `null` clears a field. */
    fun saveSettings(changes: Map<String, JsonElement>, done: (Boolean) -> Unit = {}) = updateSettings({ changes }, done)

    private fun updateSettings(change: (JsonObject) -> Map<String, JsonElement>, done: (Boolean) -> Unit) {
        viewModelScope.launch {
            writes.withLock {
                val current = state.value.settings
                if (current == null) {
                    done(false)
                    return@withLock
                }
                val next = JsonObject(current + change(current))
                var ok = false
                attempt {
                    connection.call("settings.set", buildJsonObject { put("settings", next) })
                    mutableState.update { it.copy(settings = next) }
                    ok = true
                }
                done(ok)
            }
        }
    }

    fun setSkill(name: String, enabled: Boolean) {
        updateSettings({ current ->
            val disabled = current.strings("disabled_skills").toMutableSet()
            if (enabled) disabled -= name else disabled += name
            mapOf("disabled_skills" to buildJsonArray { disabled.sorted().forEach { add(JsonPrimitive(it)) } })
        }) { saved ->
            if (saved) {
                mutableState.update { state -> state.copy(skills = state.skills.map { if (it.name == name) it.copy(enabled = enabled) else it }) }
            }
        }
    }

    /** Replaces provider [originalName] (or appends when null, or removes when [draft] is null) and saves all. */
    fun saveProvider(originalName: String?, draft: ProviderDraft?, done: (Boolean) -> Unit) = viewModelScope.launch {
        writes.withLock {
            if (!state.value.loaded) {
                mutableMessages.trySend(state.value.loadError ?: "Settings not loaded")
                done(false)
                return@withLock
            }
            var ok = false
            attempt {
                val current = state.value.providers
                val drafts = current.map { ProviderDraft(it.name, it.name, it.protocol, it.baseUrl, "", it.apiKeySet, it.models) }.toMutableList()
                val existingIndex = originalName?.let { target -> drafts.indexOfFirst { it.original == target } } ?: -1
                when {
                    draft == null -> {
                        if (existingIndex < 0) throw IllegalStateException("Provider not found")
                        drafts.removeAt(existingIndex)
                    }
                    originalName == null -> drafts += draft
                    existingIndex >= 0 -> drafts[existingIndex] = draft
                    else -> throw IllegalStateException("Provider not found")
                }
                connection.call(
                    "providers.set",
                    buildJsonObject {
                        put(
                            "providers",
                            buildJsonArray {
                                drafts.forEach { provider ->
                                    add(
                                        buildJsonObject {
                                            put("name", provider.name)
                                            // The daemon moves references of a renamed provider to its new name.
                                            provider.original?.takeIf { it != provider.name }?.let { put("renamed_from", it) }
                                            put("protocol", provider.protocol)
                                            put("base_url", provider.baseUrl)
                                            if (provider.apiKey.isNotEmpty()) put("api_key", provider.apiKey)
                                            put(
                                                "models",
                                                buildJsonArray {
                                                    provider.models.forEach { model ->
                                                        add(
                                                            buildJsonObject {
                                                                put("name", model.name)
                                                                put("vision", model.vision)
                                                                put("thinking", model.thinking)
                                                                put("thinking_enabled", model.thinkingEnabled)
                                                                put("context_window", model.contextWindow)
                                                                put("max_output", model.maxOutput)
                                                            },
                                                        )
                                                    }
                                                },
                                            )
                                        },
                                    )
                                }
                            },
                        )
                    },
                )
                ok = true
                // Refresh both providers and settings because providers.set may repair default_model.
                try {
                    val reloadedProviders = ChatViewModel.parseProviders(connection.call("providers.get"))
                    val reloadedSettings = connection.call("settings.get")
                    mutableState.update {
                        it.copy(
                            providers = reloadedProviders,
                            settings = reloadedSettings["settings"] as? JsonObject ?: it.settings,
                            defaults = reloadedSettings["defaults"] as? JsonObject ?: it.defaults,
                        )
                    }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    // Save succeeded; next load will reconcile if refresh failed transiently.
                }
            }
            done(ok)
        }
    }

    private suspend fun attempt(block: suspend () -> Unit) {
        try {
            block()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            mutableMessages.trySend(failureText(failure))
        }
    }
}

/** The pages under settings (ui.md §4). */
enum class SettingsPage {
    Providers, DefaultModel, SummaryModel, Agents, Skills, Context, Run, Storage, Licenses,
}

/**
 * How a form with unsaved changes is left: the back key and the top bar's arrow both ask before
 * dropping them. Returns what the arrow calls; [back] leaves without asking.
 */
@Composable
internal fun rememberLeaveGuard(dirty: Boolean, back: () -> Unit): () -> Unit {
    var asking by remember { mutableStateOf(false) }
    BackHandler(enabled = dirty) { asking = true }
    if (asking) {
        AlertDialog(
            onDismissRequest = { asking = false },
            title = { Text(stringResource(R.string.settings_discard_definition)) },
            confirmButton = {
                TextButton(onClick = {
                    asking = false
                    back()
                }) { Text(stringResource(R.string.settings_discard)) }
            },
            dismissButton = { TextButton(onClick = { asking = false }) { Text(stringResource(R.string.action_cancel)) } },
        )
    }
    return { if (dirty) asking = true else back() }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class)
internal fun Page(title: String, back: () -> Unit, viewModel: SettingsViewModel, actions: @Composable () -> Unit = {}, content: @Composable () -> Unit) {
    val snackbar = remember { SnackbarHostState() }
    LaunchedEffect(viewModel) { viewModel.messages.collect { snackbar.showSnackbar(it) } }
    Scaffold(
        snackbarHost = { SnackbarHost(snackbar, Modifier.imePadding()) },
        topBar = {
            TopAppBar(
                title = { Text(title) },
                navigationIcon = { IconButton(onClick = back) { Icon(Icons.AutoMirrored.Outlined.ArrowBack, stringResource(R.string.action_back)) } },
                actions = { actions() },
            )
        },
    ) { padding -> Column(Modifier.fillMaxSize().padding(padding).imePadding()) { content() } }
}

@Composable
private fun Group(@StringRes title: Int, divider: Boolean = true) {
    if (divider) {
        HorizontalDivider(
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
            color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f),
        )
    }
    Text(
        stringResource(title),
        style = MaterialTheme.typography.labelLarge,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(start = 16.dp, top = if (divider) 12.dp else 16.dp, bottom = 4.dp),
    )
}

@Composable
private fun Entry(title: String, supporting: String? = null, onClick: () -> Unit) {
    ListItem(
        headlineContent = { Text(title) },
        supportingContent = supporting?.let { { Text(it) } },
        modifier = Modifier.clickable(onClick = onClick),
    )
}

private val STORAGE_KINDS = listOf("screenshots", "attachments", "conversations", "runtime_cache")

@Composable
fun SettingsHome(
    viewModel: SettingsViewModel,
    versionName: String,
    update: UpdateStatus?,
    installUpdate: (now: Boolean) -> Unit,
    checkUpdate: () -> Unit,
    open: (SettingsPage) -> Unit,
    back: () -> Unit,
    maintenanceActions: @Composable () -> Unit = {},
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) {
        viewModel.load()
        viewModel.loadStorage()
    }
    var resumeTick by remember { mutableIntStateOf(0) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { resumeTick++ }
    val context = LocalContext.current
    val browse = { url: String ->
        runCatching { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
    }
    val notSet = stringResource(R.string.settings_not_set)
    val userSkillsEnabled = state.skills.count { !it.builtin && it.enabled }
    val skillsSummary = when {
        !state.loaded -> null
        userSkillsEnabled > 0 -> stringResource(R.string.settings_skills_count, userSkillsEnabled)
        state.skills.any { it.builtin } -> stringResource(R.string.settings_skills_builtin_only)
        else -> stringResource(R.string.settings_skills_none)
    }
    val systemNotificationsOn = remember(context, resumeTick) {
        val manager = context.getSystemService(NotificationManager::class.java)
        context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED &&
            (manager?.areNotificationsEnabled() != false) &&
            manager?.getNotificationChannel(SessionNotifications.CHANNEL)?.importance != NotificationManager.IMPORTANCE_NONE
    }
    val notificationsChecked = systemNotificationsOn && (state.settings?.bool("notifications") ?: true)
    val openNotificationSettings = {
        runCatching {
            context.startActivity(
                Intent(AndroidSettings.ACTION_APP_NOTIFICATION_SETTINGS)
                    .putExtra(AndroidSettings.EXTRA_APP_PACKAGE, context.packageName),
            )
        }
    }
    val storageTotalBytes = state.storage?.let { usage ->
        STORAGE_KINDS.sumOf { usage.obj(it)?.long("bytes") ?: 0L }
    }
    val storageSummary = when {
        storageTotalBytes != null -> stringResource(R.string.settings_storage_used, Formatter.formatShortFileSize(context, storageTotalBytes))
        state.storageError != null -> stringResource(R.string.settings_storage_error)
        else -> stringResource(R.string.settings_storage_calculating)
    }
    val repositoryUrl = remember { ProductInfo.repositoryUrl(BuildConfig.GITHUB_OWNER, BuildConfig.GITHUB_REPO) }
    val packageInfo = remember(context) { context.packageManager.getPackageInfo(context.packageName, 0) }
    val versionCode = packageInfo.longVersionCode
    val abi = Build.SUPPORTED_ABIS.firstOrNull().orEmpty().ifEmpty { "unknown" }
    val versionDetail = stringResource(R.string.settings_version_detail, versionName, versionCode, abi)
    val copyVersion: () -> Unit = {
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        val text = "HarnessGeek $versionName ($versionCode) · Android ${Build.VERSION.RELEASE} · $abi"
        clipboard?.setPrimaryClip(ClipData.newPlainText("version", text))
    }
    Page(stringResource(R.string.settings_title), back, viewModel) {
        Column(Modifier.verticalScroll(rememberScrollState())) {
            Group(R.string.settings_group_models, divider = false)
            Entry(stringResource(R.string.settings_providers), state.providers.joinToString(" · ") { it.name }.ifEmpty { notSet }) {
                open(SettingsPage.Providers)
            }
            Entry(
                stringResource(R.string.settings_default_model),
                state.settings?.text("default_model") ?: stringResource(R.string.settings_default_model_unset),
            ) {
                open(SettingsPage.DefaultModel)
            }
            // No summary model entry: summaries use the conversation's own model (owner, 2026-12-02).
            // The SummaryModel page stays for when it returns.

            Group(R.string.settings_group_agents)
            Entry(stringResource(R.string.settings_agents), state.agents.joinToString(" · ") { it.name }.ifEmpty { null }) {
                open(SettingsPage.Agents)
            }
            Entry(stringResource(R.string.settings_skills), skillsSummary) { open(SettingsPage.Skills) }

            Group(R.string.settings_group_behavior)
            Entry(stringResource(R.string.settings_context), stringResource(R.string.settings_context_summary)) {
                open(SettingsPage.Context)
            }
            Entry(stringResource(R.string.settings_run), stringResource(R.string.settings_run_summary)) {
                open(SettingsPage.Run)
            }
            ListItem(
                headlineContent = { Text(stringResource(R.string.settings_notifications)) },
                supportingContent = {
                    if (!systemNotificationsOn) {
                        Text(stringResource(R.string.settings_notifications_disabled_system), color = MaterialTheme.colorScheme.error)
                    } else {
                        Text(stringResource(R.string.settings_notifications_summary))
                    }
                },
                trailingContent = {
                    Switch(
                        checked = notificationsChecked,
                        enabled = state.settings != null && systemNotificationsOn,
                        onCheckedChange = null,
                    )
                },
                modifier = if (!systemNotificationsOn) {
                    Modifier.clickable { openNotificationSettings() }
                } else {
                    Modifier.toggleable(
                        value = notificationsChecked,
                        enabled = state.settings != null,
                        role = Role.Switch,
                        onValueChange = { viewModel.saveSettings(mapOf("notifications" to JsonPrimitive(it))) },
                    )
                },
            )

            Group(R.string.settings_group_data)
            Entry(stringResource(R.string.settings_storage), storageSummary) { open(SettingsPage.Storage) }
            maintenanceActions()

            Group(R.string.settings_group_about)
            if (update?.supported == true) UpdateEntry(update, installUpdate, checkUpdate, browse)
            Entry(stringResource(R.string.settings_licenses), stringResource(R.string.settings_licenses_summary)) {
                open(SettingsPage.Licenses)
            }
            if (repositoryUrl != null) {
                Entry(stringResource(R.string.settings_homepage), "github.com/${BuildConfig.GITHUB_OWNER}/${BuildConfig.GITHUB_REPO}") {
                    browse(repositoryUrl)
                }
            }
            Entry(stringResource(R.string.settings_support), stringResource(R.string.settings_support_detail)) {
                browse("https://ko-fi.com/zephyr7030")
            }
            Entry(stringResource(R.string.settings_version), versionDetail, onClick = copyVersion)
            Spacer(Modifier.padding(16.dp))
        }
    }
}

/**
 * The in-App update, shown only here (owner, 2026-12-08): what the backend knows of a newer
 * release and how far installing it has come. Installing waits for running work unless the user
 * chooses to stop it.
 */
@Composable
private fun UpdateEntry(update: UpdateStatus, install: (now: Boolean) -> Unit, check: () -> Unit, browse: (String) -> Any) {
    val context = LocalContext.current
    var confirmNow by remember { mutableStateOf(false) }
    val target = update.latestVersion?.let { stringResource(R.string.settings_update_to, it) }
    val headline = target ?: stringResource(R.string.settings_update_check)
    val supporting = when (update.phase) {
        "checking" -> stringResource(R.string.settings_update_checking)
        "available" -> stringResource(R.string.settings_update_restarts)
        "downloading" -> stringResource(
            R.string.settings_update_downloading,
            update.total?.takeIf { it > 0 }?.let { "${update.received * 100 / it}%" }
                ?: Formatter.formatShortFileSize(context, update.received),
        )
        "ready" -> stringResource(if (update.now) R.string.settings_update_installing else R.string.settings_update_waiting)
        "installing" -> stringResource(R.string.settings_update_installing)
        "failed" -> stringResource(
            if (target != null) R.string.settings_update_failed else R.string.settings_update_check_failed,
            update.error.orEmpty(),
        )
        else -> stringResource(R.string.settings_update_latest)
    }
    val onClick: (() -> Unit)? = when (update.phase) {
        "idle" -> check
        "available" -> ({ install(false) })
        "failed" -> if (target != null) ({ install(false) }) else check
        else -> null
    }
    ListItem(
        headlineContent = { Text(headline) },
        supportingContent = { Text(supporting) },
        trailingContent = when {
            update.phase == "ready" && !update.now -> ({ TextButton(onClick = { confirmNow = true }) { Text(stringResource(R.string.settings_update_now)) } })
            update.phase == "available" && update.changelog != null ->
                ({ TextButton(onClick = { browse(update.changelog) }) { Text(stringResource(R.string.settings_update_changelog)) } })
            else -> null
        },
        modifier = if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier,
    )
    if (confirmNow) {
        AlertDialog(
            onDismissRequest = { confirmNow = false },
            title = { Text(stringResource(R.string.settings_update_now_title)) },
            text = { Text(stringResource(R.string.settings_update_now_text)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmNow = false
                    install(true)
                }) { Text(stringResource(R.string.settings_update_now)) }
            },
            dismissButton = { TextButton(onClick = { confirmNow = false }) { Text(stringResource(R.string.action_cancel)) } },
        )
    }
}

@Composable
fun ProvidersPage(viewModel: SettingsViewModel, edit: (String?) -> Unit, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { viewModel.ensureLoaded() }
    Page(
        stringResource(R.string.settings_providers),
        back,
        viewModel,
        actions = {
            IconButton(onClick = { edit(null) }, enabled = state.loaded) {
                Icon(Icons.Outlined.Add, stringResource(R.string.settings_provider_add))
            }
        },
    ) {
        when {
            !state.loaded && state.loadError != null -> {
                Text(state.loadError!!, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp))
                TextButton(onClick = viewModel::load, modifier = Modifier.padding(horizontal = 12.dp)) {
                    Text(stringResource(R.string.settings_retry))
                }
            }
            !state.loaded -> {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            }
            state.providers.isEmpty() -> {
                Text(stringResource(R.string.settings_providers_empty), modifier = Modifier.padding(16.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            else -> {
                LazyColumn {
                    items(state.providers, key = { it.name }, contentType = { "provider" }) { provider ->
                        Entry(provider.name, providerStatusSummary(provider)) { edit(provider.name) }
                    }
                }
            }
        }
    }
}

@Composable
private fun providerStatusSummary(provider: ProviderInfo): String {
    if (!provider.apiKeySet) return stringResource(R.string.provider_status_no_key)
    val total = provider.models.size
    if (total == 0) return stringResource(R.string.provider_status_no_models)
    val ready = provider.availableModels.size
    val pending = total - ready
    return when {
        pending > 0 && ready > 0 -> stringResource(R.string.provider_status_mixed, ready, pending)
        pending > 0 -> stringResource(R.string.provider_status_pending_only, pending)
        else -> stringResource(R.string.provider_status_ready, ready)
    }
}

internal data class ProviderUrlAnalysis(
    val normalizedUrl: String,
    val detectedProtocol: String?,
    val recognizedVendor: String?,
)

private val GEMINI_METHOD_SUFFIX = Regex("""/models/[^/:?]+:(?:streamGenerateContent|generateContent)(?:\?.*)?$""")

/**
 * Strips pasted API endpoint suffixes (like `/chat/completions`, `/v1/messages`, `:generateContent`)
 * and infers protocol + vendor label from known provider hostnames (ui.md §4).
 */
internal fun analyzeProviderUrl(raw: String, currentProtocol: String = "openai"): ProviderUrlAnalysis {
    var url = raw.trim().trimEnd('/')
    val uri = runCatching { URI(url) }.getOrNull()
    val host = uri?.host?.lowercase().orEmpty()
    val rawPath = uri?.path?.lowercase().orEmpty()

    val anthropicPath = "/anthropic" in rawPath || rawPath.endsWith("/messages") || rawPath.endsWith("/complete")
    val (detectedProtocol, vendor) = when {
        host == "opencode.ai" && "/go/" in rawPath ->
            (if (anthropicPath) "anthropic" else "openai") to "OpenCode Go"
        host == "opencode.ai" ->
            (if (anthropicPath) "anthropic" else "openai") to "OpenCode Zen"
        host == "api.deepseek.com" || host.endsWith(".deepseek.com") ->
            (if (anthropicPath) "anthropic" else "openai") to "DeepSeek"
        host == "api.openai.com" || host.endsWith(".openai.com") -> "openai" to "OpenAI"
        host == "openrouter.ai" || host.endsWith(".openrouter.ai") -> "openai" to "OpenRouter"
        host == "api.groq.com" -> "openai" to "Groq"
        host == "api.mistral.ai" -> "openai" to "Mistral"
        host == "api.x.ai" -> "openai" to "xAI"
        host == "api.anthropic.com" || host.endsWith(".anthropic.com") -> "anthropic" to "Anthropic"
        host == "generativelanguage.googleapis.com" || host == "aiplatform.googleapis.com" ->
            if ("/openai" in rawPath) "openai" to "Gemini" else "gemini" to "Gemini"
        else -> null to null
    }

    val effectiveProtocol = detectedProtocol ?: currentProtocol
    url = url.replace(GEMINI_METHOD_SUFFIX, "")
    val suffixes = when (effectiveProtocol) {
        "anthropic" -> listOf("/v1/messages", "/v1/complete", "/messages", "/v1/models", "/models", "/v1")
        "gemini" -> listOf("/models")
        else -> listOf("/chat/completions", "/completions", "/responses", "/models")
    }
    for (suffix in suffixes) {
        if (url.endsWith(suffix, ignoreCase = true)) {
            url = url.dropLast(suffix.length).trimEnd('/')
            break
        }
    }
    return ProviderUrlAnalysis(url, detectedProtocol, vendor)
}

private fun protocolLabel(protocol: String) = when (protocol) {
    "anthropic" -> "Anthropic"
    "gemini" -> "Gemini"
    else -> "OpenAI"
}

private val PROTOCOLS = listOf("openai", "anthropic", "gemini")

private val THINKING_STYLES = mapOf(
    "openai" to listOf("none", "thinking_type", "reasoning_effort"),
    "anthropic" to listOf("none", "adaptive", "budget_tokens"),
    "gemini" to listOf("none", "thinking_level", "thinking_budget"),
)

@Composable
private fun thinkingLabel(style: String): String = stringResource(
    when (style) {
        "thinking_type" -> R.string.thinking_type
        "reasoning_effort" -> R.string.thinking_reasoning_effort
        "adaptive" -> R.string.thinking_adaptive
        "budget_tokens" -> R.string.thinking_budget_tokens
        "thinking_level" -> R.string.thinking_level
        "thinking_budget" -> R.string.thinking_budget
        else -> R.string.thinking_none
    },
)

private data class ProviderPreset(val name: String, val protocol: String, val url: String)

private val ProviderPresets = listOf(
    ProviderPreset("OpenCode Go", "openai", "https://opencode.ai/inference/go/openai/v1"),
    ProviderPreset("OpenCode Zen", "openai", "https://opencode.ai/inference/openai/v1"),
    ProviderPreset("DeepSeek", "openai", "https://api.deepseek.com"),
    ProviderPreset("OpenAI", "openai", "https://api.openai.com/v1"),
    ProviderPreset("Anthropic", "anthropic", "https://api.anthropic.com"),
    ProviderPreset("Gemini", "gemini", "https://generativelanguage.googleapis.com/v1beta"),
    ProviderPreset("OpenRouter", "openai", "https://openrouter.ai/api/v1"),
)

private data class ModelLookup(val protocol: String, val baseUrl: String, val key: String)

@Composable
private fun ProtocolCards(
    selected: String,
    select: (String) -> Unit,
) {
    Text(
        stringResource(R.string.provider_protocol),
        style = MaterialTheme.typography.labelLarge,
        color = MaterialTheme.colorScheme.primary,
    )
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        PROTOCOLS.forEach { value ->
            val titleRes = when (value) {
                "anthropic" -> R.string.provider_protocol_anthropic
                "gemini" -> R.string.provider_protocol_gemini
                else -> R.string.provider_protocol_openai
            }
            val descRes = when (value) {
                "anthropic" -> R.string.provider_protocol_anthropic_desc
                "gemini" -> R.string.provider_protocol_gemini_desc
                else -> R.string.provider_protocol_openai_desc
            }
            val isSelected = selected == value
            OutlinedCard(
                modifier = Modifier
                    .fillMaxWidth()
                    .selectable(selected = isSelected, role = Role.RadioButton) { select(value) },
                border = BorderStroke(
                    width = if (isSelected) 1.5.dp else 1.dp,
                    color = if (isSelected) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.outlineVariant,
                ),
            ) {
                Row(
                    Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    RadioButton(selected = isSelected, onClick = null)
                    Spacer(Modifier.width(10.dp))
                    Column(Modifier.weight(1f)) {
                        Text(stringResource(titleRes), style = MaterialTheme.typography.titleSmall)
                        Text(
                            stringResource(descRes),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
fun ProviderEditor(viewModel: SettingsViewModel, originalName: String?, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { viewModel.ensureLoaded() }
    if (!state.loaded) {
        Page(originalName ?: stringResource(R.string.settings_provider_add), back, viewModel) {
            if (state.loadError != null) {
                Text(state.loadError!!, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp))
                TextButton(onClick = viewModel::load, modifier = Modifier.padding(horizontal = 12.dp)) {
                    Text(stringResource(R.string.settings_retry))
                }
            } else {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            }
        }
        return
    }
    val existing = originalName?.let { target -> state.providers.firstOrNull { it.name == target } }
    if (originalName != null && existing == null) {
        Page(originalName, back, viewModel) {
            Text(stringResource(R.string.settings_providers_empty), color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(16.dp))
        }
        return
    }
    val isNew = existing == null
    var step by remember(originalName) { mutableIntStateOf(if (isNew) 1 else 0) }
    var selectedPreset by remember(originalName) { mutableStateOf<String?>(null) }
    var name by remember(originalName) { mutableStateOf(existing?.name.orEmpty()) }
    var protocol by remember(originalName) { mutableStateOf(existing?.protocol ?: "openai") }
    var baseUrl by remember(originalName) { mutableStateOf(existing?.baseUrl.orEmpty()) }
    var apiKey by remember(originalName) { mutableStateOf("") }
    var recognizedVendor by remember(originalName) { mutableStateOf<String?>(null) }
    val models = remember(originalName) { mutableStateListOf<ModelSpec>().apply { addAll(existing?.models.orEmpty()) } }
    var deleting by remember(originalName) { mutableStateOf(false) }
    var saving by remember(originalName) { mutableStateOf(false) }
    var lookup by remember(originalName) { mutableStateOf<ModelLookup?>(null) }
    var fetchFailure by remember(originalName) { mutableStateOf<Pair<String?, String?>?>(null) }
    var offered by remember(originalName) { mutableStateOf<List<ModelSpec>?>(null) }

    val effectiveName = name.trim().ifEmpty {
        if (isNew) selectedPreset ?: protocolLabel(protocol) else ""
    }
    val needsKey = existing == null || !existing.apiKeySet
    val addressValid = runCatching { URI(baseUrl.trim()) }.getOrNull()?.let { uri ->
        (uri.scheme == "https" || uri.scheme == "http") && !uri.host.isNullOrBlank()
    } == true
    val duplicate = state.providers.any { it.name == effectiveName && it.name != existing?.name }
    val credentialsValid = effectiveName.isNotBlank() && '/' !in effectiveName && !duplicate && addressValid && (!needsKey || apiKey.isNotEmpty())
    val modelsValid = models.all { it.name.isNotBlank() && !it.limitsConflict } && models.map { it.name }.toSet().size == models.size
    val valid = credentialsValid && modelsValid && !saving

    fun switchProtocol(next: String, clearRecognition: Boolean) {
        protocol = next
        if (clearRecognition) recognizedVendor = null
        lookup = null
        models.replaceAll { if (it.thinking in THINKING_STYLES.getValue(next)) it else it.copy(thinking = "none") }
    }

    fun fetch(key: String = apiKey) {
        fetchFailure = null
        lookup = ModelLookup(protocol, baseUrl, key)
    }

    LaunchedEffect(lookup) {
        val request = lookup ?: return@LaunchedEffect
        viewModel.fetchModels(request.protocol, request.baseUrl, request.key, existing?.name) { found, cause, message ->
            if (lookup != request) return@fetchModels
            lookup = null
            if (found == null) fetchFailure = cause to message else offered = found
        }
    }

    val dirty = if (existing == null) {
        selectedPreset != null || name.isNotBlank() || baseUrl.isNotBlank() || apiKey.isNotEmpty() || models.isNotEmpty()
    } else {
        name != existing.name || protocol != existing.protocol || baseUrl != existing.baseUrl ||
            apiKey.isNotEmpty() || models.toList() != existing.models
    }
    val leave = rememberLeaveGuard(dirty, back)

    if (isNew && step == 2) {
        BackHandler {
            step = 1
            lookup = null
        }
    }

    val navigateBack: () -> Unit = {
        if (isNew && step == 2) {
            step = 1
            lookup = null
        } else {
            leave()
        }
    }

    val saveProvider: () -> Unit = {
        if (!saving) {
            saving = true
            viewModel.saveProvider(
                existing?.name,
                ProviderDraft(existing?.name, effectiveName, protocol, baseUrl.trim(), apiKey, existing?.apiKeySet ?: false, models.toList()),
            ) { saved ->
                saving = false
                if (saved) back()
            }
        }
    }

    Page(
        existing?.name ?: stringResource(R.string.settings_provider_add),
        navigateBack,
        viewModel,
        actions = {
            if (existing != null) {
                IconButton(enabled = !saving, onClick = { deleting = true }) {
                    Icon(Icons.Outlined.Delete, stringResource(R.string.chat_delete))
                }
            }
            if (!isNew || step == 2) {
                TextButton(enabled = valid, onClick = saveProvider) { Text(stringResource(R.string.action_save)) }
            }
        },
    ) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (isNew && step == 1) {
                Text(
                    stringResource(R.string.provider_presets),
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.primary,
                )
                LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    items(ProviderPresets, key = { it.name }) { preset ->
                        val active = selectedPreset == preset.name
                        FilterChip(
                            selected = active,
                            onClick = {
                                if (active) {
                                    selectedPreset = null
                                } else {
                                    val changed = selectedPreset != preset.name
                                    selectedPreset = preset.name
                                    name = preset.name
                                    baseUrl = preset.url
                                    recognizedVendor = null
                                    if (changed) {
                                        models.clear()
                                        offered = null
                                        fetchFailure = null
                                    }
                                    switchProtocol(preset.protocol, clearRecognition = true)
                                }
                            },
                            label = { Text(preset.name) },
                        )
                    }
                }
                if (selectedPreset != null) {
                    OutlinedCard(Modifier.fillMaxWidth()) {
                        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(selectedPreset.orEmpty(), style = MaterialTheme.typography.titleSmall, modifier = Modifier.weight(1f))
                                TextButton(onClick = { selectedPreset = null }) {
                                    Text(stringResource(R.string.provider_switch_to_manual))
                                }
                            }
                            Text(baseUrl, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    EditableValue(stringResource(R.string.provider_name), name, { name = it.trim() })
                    if (duplicate) {
                        Text(stringResource(R.string.provider_duplicate_name), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                    } else if ('/' in effectiveName) {
                        Text(stringResource(R.string.provider_name_slash_error), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                    }
                    key(selectedPreset) {
                        EditableValue(
                            stringResource(R.string.provider_api_key),
                            apiKey,
                            { apiKey = it.trim() },
                            display = if (apiKey.isNotEmpty()) "••••••••" else "",
                            supporting = if (apiKey.isEmpty()) stringResource(R.string.provider_api_key_required) else null,
                            keyboardType = KeyboardType.Password,
                            initialOpen = apiKey.isEmpty(),
                        )
                    }
                } else {
                    Text(
                        stringResource(R.string.provider_manual_entry),
                        style = MaterialTheme.typography.labelLarge,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    ProtocolCards(selected = protocol) { switchProtocol(it, clearRecognition = true) }
                    recognizedVendor?.let { vendor ->
                        Text(
                            stringResource(R.string.provider_recognized_vendor, vendor),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.primary,
                        )
                    }
                    EditableValue(
                        stringResource(R.string.provider_name),
                        name,
                        { name = it.trim() },
                        supporting = stringResource(R.string.provider_name_optional_hint, protocolLabel(protocol)),
                        valid = { true },
                    )
                    if (duplicate) {
                        Text(stringResource(R.string.provider_duplicate_name), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                    } else if ('/' in effectiveName) {
                        Text(stringResource(R.string.provider_name_slash_error), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                    }
                    EditableValue(
                        stringResource(R.string.provider_base_url),
                        baseUrl,
                        { input ->
                            val analyzed = analyzeProviderUrl(input, protocol)
                            baseUrl = analyzed.normalizedUrl
                            if (analyzed.detectedProtocol != null) {
                                switchProtocol(analyzed.detectedProtocol, clearRecognition = false)
                                recognizedVendor = analyzed.recognizedVendor
                            } else {
                                recognizedVendor = null
                            }
                        },
                        supporting = stringResource(when (protocol) {
                            "anthropic" -> R.string.provider_base_url_anthropic
                            "gemini" -> R.string.provider_base_url_gemini
                            else -> R.string.provider_base_url_openai
                        }),
                        keyboardType = KeyboardType.Uri,
                        valid = { it.trim().startsWith("https://") || it.trim().startsWith("http://") },
                    )
                    if (baseUrl.isNotBlank() && !addressValid) {
                        Text(stringResource(R.string.provider_base_url_invalid), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                    }
                    EditableValue(
                        stringResource(R.string.provider_api_key),
                        apiKey,
                        { apiKey = it.trim() },
                        display = if (apiKey.isNotEmpty()) "••••••••" else "",
                        supporting = if (apiKey.isEmpty()) stringResource(R.string.provider_api_key_required) else null,
                        keyboardType = KeyboardType.Password,
                    )
                }
                Button(
                    enabled = credentialsValid,
                    modifier = Modifier.fillMaxWidth(),
                    onClick = {
                        step = 2
                        offered = null
                        fetch()
                    },
                ) { Text(stringResource(R.string.provider_next_fetch_models)) }
            } else if (isNew && step == 2) {
                when {
                    lookup != null -> {
                        Row(
                            Modifier.fillMaxWidth().padding(vertical = 12.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                            Text(stringResource(R.string.provider_models_fetching))
                        }
                    }
                    fetchFailure != null -> {
                        val (cause, message) = fetchFailure!!
                        OutlinedCard(Modifier.fillMaxWidth()) {
                            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                Text(
                                    listOfNotNull(causeText(cause), message).joinToString("\n"),
                                    color = MaterialTheme.colorScheme.error,
                                    style = MaterialTheme.typography.bodySmall,
                                )
                                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    OutlinedButton(onClick = navigateBack) { Text(stringResource(R.string.provider_back_edit)) }
                                    Button(onClick = { fetch() }) { Text(stringResource(R.string.provider_retry_fetch)) }
                                }
                            }
                        }
                    }
                    offered != null -> {
                        val list = offered.orEmpty()
                        if (list.isEmpty()) {
                            Text(
                                stringResource(R.string.provider_models_empty),
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                style = MaterialTheme.typography.bodySmall,
                            )
                        } else {
                            val searchState = rememberTextFieldState()
                            val query = searchState.text.toString().trim()
                            val filtered = remember(list, query) {
                                if (query.isEmpty()) list else list.filter { it.name.contains(query, ignoreCase = true) }
                            }
                            if (list.size > 8) {
                                Box(Modifier.fillMaxWidth().inputFrame().padding(horizontal = 14.dp, vertical = 10.dp)) {
                                    InputField(searchState, stringResource(R.string.provider_search_models))
                                }
                            }
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(
                                    stringResource(R.string.provider_models_found, list.size),
                                    style = MaterialTheme.typography.titleSmall,
                                    modifier = Modifier.weight(1f),
                                )
                                val allChosen = filtered.isNotEmpty() && filtered.all { candidate -> models.any { it.name == candidate.name } }
                                TextButton(enabled = filtered.isNotEmpty(), onClick = {
                                    if (allChosen) {
                                        val offeredNames = filtered.mapTo(HashSet()) { it.name }
                                        models.removeAll { it.name in offeredNames }
                                    } else {
                                        val presentNames = models.mapTo(HashSet()) { it.name }
                                        filtered.filterNot { it.name in presentNames }.forEach { models += it }
                                    }
                                }) {
                                    Text(stringResource(if (allChosen) R.string.provider_clear_selection else R.string.provider_select_all))
                                }
                            }
                            LazyColumn(Modifier.fillMaxWidth().heightIn(max = 260.dp)) {
                                items(filtered, key = { it.name }, contentType = { "offered" }) { candidate ->
                                    val checked = models.any { it.name == candidate.name }
                                    val toggle: () -> Unit = {
                                        if (checked) models.removeAll { it.name == candidate.name }
                                        else models += candidate
                                    }
                                    ListItem(
                                        headlineContent = { Text(candidate.name) },
                                        supportingContent = {
                                            val limits = if (candidate.limitsValid) {
                                                formatModelLimits(candidate)
                                            } else {
                                                stringResource(R.string.model_limits_pending)
                                            }
                                            Text(listOfNotNull(limits, thinkingLabel(candidate.thinking).takeIf { candidate.thinking != "none" }).joinToString(" · "))
                                        },
                                        leadingContent = { Checkbox(checked = checked, onCheckedChange = { toggle() }) },
                                        modifier = Modifier.clickable(onClick = toggle),
                                    )
                                }
                            }
                        }
                    }
                }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        stringResource(R.string.provider_selected_models, models.size),
                        style = MaterialTheme.typography.titleSmall,
                        modifier = Modifier.weight(1f),
                    )
                    TextButton(onClick = { models += ModelSpec("", vision = false, thinking = "none", contextWindow = 0, maxOutput = 0, thinkingEnabled = state.defaultThinkingEnabled) }) {
                        Text(stringResource(R.string.provider_model_add))
                    }
                }
                if (!modelsValid) {
                    Text(stringResource(R.string.provider_models_invalid_hint), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
                models.forEachIndexed { position, model ->
                    key(model.name.ifEmpty { "blank-$position" }) {
                        ModelEditor(
                            model = model,
                            protocol = protocol,
                            defaultExpanded = models.size <= 3 || model.name.isBlank() || !model.limitsValid,
                            change = { models[position] = it },
                            remove = { models.removeAt(position) },
                        )
                    }
                }
            } else {
                EditableValue(stringResource(R.string.provider_name), name, { name = it.trim() })
                if (duplicate) {
                    Text(stringResource(R.string.provider_duplicate_name), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                } else if ('/' in effectiveName) {
                    Text(stringResource(R.string.provider_name_slash_error), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
                ProtocolCards(selected = protocol) { switchProtocol(it, clearRecognition = true) }
                EditableValue(
                    stringResource(R.string.provider_base_url),
                    baseUrl,
                    { input ->
                        baseUrl = analyzeProviderUrl(input, protocol).normalizedUrl
                        lookup = null
                    },
                    supporting = stringResource(when (protocol) {
                        "anthropic" -> R.string.provider_base_url_anthropic
                        "gemini" -> R.string.provider_base_url_gemini
                        else -> R.string.provider_base_url_openai
                    }),
                    keyboardType = KeyboardType.Uri,
                    valid = { it.trim().startsWith("https://") || it.trim().startsWith("http://") },
                )
                if (baseUrl.isNotBlank() && !addressValid) {
                    Text(stringResource(R.string.provider_base_url_invalid), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
                EditableValue(
                    stringResource(R.string.provider_api_key),
                    apiKey,
                    { key ->
                        apiKey = key.trim()
                        lookup = null
                    },
                    display = if (apiKey.isNotEmpty() || !needsKey) "••••••••" else "",
                    supporting = stringResource(if (needsKey && apiKey.isEmpty()) R.string.provider_api_key_required else R.string.provider_api_key_kept),
                    keyboardType = KeyboardType.Password,
                    valid = { !needsKey || it.isNotBlank() },
                )
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(stringResource(R.string.provider_models), style = MaterialTheme.typography.titleSmall, modifier = Modifier.weight(1f))
                    TextButton(
                        enabled = addressValid && (apiKey.isNotEmpty() || !needsKey) && lookup == null,
                        onClick = { fetch() },
                    ) { Text(stringResource(if (lookup != null) R.string.provider_models_fetching else R.string.provider_models_fetch)) }
                    TextButton(onClick = { models += ModelSpec("", vision = false, thinking = "none", contextWindow = 0, maxOutput = 0, thinkingEnabled = state.defaultThinkingEnabled) }) {
                        Text(stringResource(R.string.provider_model_add))
                    }
                }
                fetchFailure?.let { (cause, message) ->
                    Text(
                        listOfNotNull(causeText(cause), message).joinToString("\n"),
                        color = MaterialTheme.colorScheme.error,
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
                if (offered != null && offered.orEmpty().isEmpty()) {
                    Text(
                        stringResource(R.string.provider_models_empty),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
                if (!modelsValid) {
                    Text(stringResource(R.string.provider_models_invalid_hint), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
                models.forEachIndexed { position, model ->
                    key(model.name.ifEmpty { "blank-$position" }) {
                        ModelEditor(
                            model = model,
                            protocol = protocol,
                            defaultExpanded = models.size <= 3 || model.name.isBlank() || !model.limitsValid,
                            change = { models[position] = it },
                            remove = { models.removeAt(position) },
                        )
                    }
                }
            }
        }
    }
    if (!isNew) {
        offered?.takeIf { it.isNotEmpty() }?.let { list ->
            ModelPicker(
                offered = list,
                present = models.map { it.name }.toSet(),
                close = { offered = null },
            ) { chosen ->
                offered = null
                fetchFailure = null
                models += chosen
            }
        }
    }
    if (deleting && existing != null) {
        AlertDialog(
            onDismissRequest = { deleting = false },
            title = { Text(stringResource(R.string.provider_delete_title)) },
            text = { Text(existing.name) },
            confirmButton = {
                TextButton(enabled = !saving, onClick = {
                    deleting = false
                    saving = true
                    viewModel.saveProvider(existing.name, null) { saved ->
                        saving = false
                        if (saved) back()
                    }
                }) { Text(stringResource(R.string.chat_delete)) }
            },
            dismissButton = { TextButton(onClick = { deleting = false }) { Text(stringResource(R.string.action_cancel)) } },
        )
    }
}

/**
 * The models a provider listed, to tick and add. What the list did not tell (a limit of 0) is
 * left for the user to fill in the model's editor.
 */
@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun ModelPicker(offered: List<ModelSpec>, present: Set<String>, close: () -> Unit, add: (List<ModelSpec>) -> Unit) {
    val chosen = remember { mutableStateListOf<String>() }
    val searchState = rememberTextFieldState()
    val query = searchState.text.toString().trim()
    val filtered = remember(offered, query) {
        if (query.isEmpty()) offered else offered.filter { it.name.contains(query, ignoreCase = true) }
    }
    ModalBottomSheet(onDismissRequest = close) {
        Row(Modifier.padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(
                stringResource(R.string.provider_models_found, offered.size),
                style = MaterialTheme.typography.titleSmall,
                modifier = Modifier.weight(1f),
            )
            TextButton(enabled = chosen.isNotEmpty(), onClick = { add(offered.filter { it.name in chosen }) }) {
                Text(stringResource(R.string.provider_models_add_chosen, chosen.size))
            }
        }
        if (offered.size > 8) {
            Box(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp).inputFrame().padding(horizontal = 14.dp, vertical = 10.dp)) {
                InputField(searchState, stringResource(R.string.provider_search_models))
            }
        }
        LazyColumn(Modifier.navigationBarsPadding()) {
            items(filtered, key = { it.name }, contentType = { "picker-model" }) { model ->
                val added = model.name in present
                val checked = added || model.name in chosen
                ListItem(
                    headlineContent = { Text(model.name) },
                    supportingContent = {
                        val limits = if (model.limitsValid) {
                            formatModelLimits(model)
                        } else {
                            stringResource(R.string.provider_model_limits_unknown)
                        }
                        Text(listOfNotNull(limits, thinkingLabel(model.thinking).takeIf { model.thinking != "none" }).joinToString(" · "))
                    },
                    leadingContent = {
                        Checkbox(checked = checked, enabled = !added, onCheckedChange = { on -> if (on) chosen += model.name else chosen -= model.name })
                    },
                    modifier = Modifier.clickable(enabled = !added) {
                        if (model.name in chosen) chosen -= model.name else chosen += model.name
                    },
                )
            }
        }
    }
}

private fun formatTokenCount(tokens: Long): String =
    if (tokens >= 1000L) "${tokens / 1000}K" else "$tokens"

@Composable
private fun formatModelLimits(model: ModelSpec): String =
    "${formatTokenCount(model.contextWindow)} / ${formatTokenCount(model.maxOutput)}"

@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun ModelEditor(
    model: ModelSpec,
    protocol: String,
    defaultExpanded: Boolean = true,
    change: (ModelSpec) -> Unit,
    remove: () -> Unit,
) {
    var expanded by remember { mutableStateOf(defaultExpanded) }
    var styles by remember { mutableStateOf(false) }
    OutlinedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (!expanded) {
                Row(
                    Modifier.fillMaxWidth().clickable { expanded = true },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(model.name.ifBlank { stringResource(R.string.model_name) }, style = MaterialTheme.typography.titleSmall)
                        val summary = listOfNotNull(
                            if (model.limitsValid) formatModelLimits(model) else stringResource(R.string.model_limits_pending),
                            thinkingLabel(model.thinking).takeIf { model.thinking != "none" },
                        ).joinToString(" · ")
                        Text(
                            summary,
                            style = MaterialTheme.typography.bodySmall,
                            color = if (model.limitsConflict) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    IconButton(onClick = remove) { Icon(Icons.Outlined.Delete, stringResource(R.string.chat_delete)) }
                    Icon(Icons.Outlined.ExpandMore, contentDescription = null)
                }
            } else {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    EditableValue(stringResource(R.string.model_name), model.name, { change(model.copy(name = it.trim())) }, Modifier.weight(1f))
                    IconButton(onClick = remove) { Icon(Icons.Outlined.Delete, stringResource(R.string.chat_delete)) }
                    if (model.name.isNotBlank() && model.limitsValid) {
                        IconButton(onClick = { expanded = false }) { Icon(Icons.Outlined.ExpandLess, contentDescription = null) }
                    }
                }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(stringResource(R.string.model_vision), modifier = Modifier.weight(1f))
                    Switch(model.vision, { change(model.copy(vision = it)) })
                }
                ExposedDropdownMenuBox(expanded = styles, onExpandedChange = { styles = it }) {
                    ListItem(
                        headlineContent = { Text(stringResource(R.string.model_thinking)) },
                        supportingContent = { Text(thinkingLabel(model.thinking)) },
                        trailingContent = { ExposedDropdownMenuDefaults.TrailingIcon(styles) },
                        modifier = Modifier.fillMaxWidth().menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable),
                    )
                    ExposedDropdownMenu(expanded = styles, onDismissRequest = { styles = false }) {
                        THINKING_STYLES.getValue(protocol).forEach { style ->
                            DropdownMenuItem(text = { Text(thinkingLabel(style)) }, onClick = {
                                styles = false
                                change(model.copy(thinking = style))
                            })
                        }
                    }
                }
                if (model.thinking != "none") {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(stringResource(R.string.chat_thinking_switch), modifier = Modifier.weight(1f))
                        Switch(model.thinkingEnabled, { change(model.copy(thinkingEnabled = it)) })
                    }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    NumberField(
                        stringResource(R.string.model_context_window),
                        model.contextWindow.toString(),
                        Modifier.weight(1f),
                    ) { raw -> change(model.copy(contextWindow = raw.toLongOrNull() ?: 0L)) }
                    NumberField(
                        stringResource(R.string.model_max_output),
                        model.maxOutput.toString(),
                        Modifier.weight(1f),
                    ) { raw -> change(model.copy(maxOutput = raw.toLongOrNull() ?: 0L)) }
                }
                // The daemon refuses limits like these; saying which model keeps the user from hunting for it.
                if (!model.limitsValid) {
                    Text(
                        stringResource(if (model.limitsConflict) R.string.model_limits_invalid else R.string.model_limits_pending),
                        color = if (model.limitsConflict) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            }
        }
    }
}

@Composable
private fun NumberField(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
    supporting: String? = null,
    maxValue: Long = Long.MAX_VALUE,
    change: (String) -> Unit,
) {
    EditableValue(
        label,
        value,
        change,
        modifier,
        supporting,
        keyboardType = KeyboardType.Number,
        valid = { raw -> raw.isNotEmpty() && raw.all(Char::isDigit) && raw.toLongOrNull()?.let { it in 0L..maxValue } == true },
    )
}

/** Picks the default or summary model; unset follows the daemon's fallback. */
@Composable
fun ModelChoicePage(viewModel: SettingsViewModel, field: String, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { viewModel.ensureLoaded() }
    var saving by remember { mutableStateOf(false) }
    val current = state.settings?.text(field)
    val title = stringResource(if (field == "default_model") R.string.settings_default_model else R.string.settings_summary_model)
    val unset = stringResource(if (field == "default_model") R.string.settings_default_model_unset else R.string.settings_summary_model_unset)
    fun pick(value: JsonElement) {
        if (saving) return
        saving = true
        viewModel.saveSettings(mapOf(field to value)) { saved ->
            saving = false
            if (saved) back()
        }
    }
    Page(title, back, viewModel) {
        if (!state.loaded) {
            if (state.loadError != null) {
                Text(state.loadError!!, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp))
                TextButton(onClick = viewModel::load, modifier = Modifier.padding(horizontal = 12.dp)) {
                    Text(stringResource(R.string.settings_retry))
                }
            } else {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            }
            return@Page
        }
        LazyColumn {
            item {
                ModelChoiceRow(unset, null, current == null) { pick(JsonNull) }
            }
            modelChoices(state.providers, emptyList(), current) { reference ->
                pick(JsonPrimitive(reference))
            }
        }
    }
}

private val U32_SETTINGS = setOf("keep_tool_results", "screenshot_retention_days")

/** A page of number settings, each showing its default (ui.md §4). */
@Composable
fun NumbersPage(
    viewModel: SettingsViewModel,
    page: SettingsPage,
    back: () -> Unit,
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { viewModel.ensureLoaded() }
    val title = stringResource(if (page == SettingsPage.Context) R.string.settings_context else R.string.settings_run)
    val settings = state.settings
    if (settings == null) {
        Page(title, back, viewModel) {
            if (state.loadError != null) {
                Text(state.loadError!!, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp))
                TextButton(onClick = viewModel::load, modifier = Modifier.padding(horizontal = 12.dp)) {
                    Text(stringResource(R.string.settings_retry))
                }
            } else {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            }
        }
        return
    }
    val fields = when (page) {
        SettingsPage.Context -> listOf(
            "clear_trigger_tokens" to R.string.settings_clear_trigger,
            "keep_tool_results" to R.string.settings_keep_tool_results,
            "clear_at_least_tokens" to R.string.settings_clear_at_least,
            "summary_trigger_tokens" to R.string.settings_summary_trigger,
            "summary_keep_tokens" to R.string.settings_summary_keep,
        )
        else -> listOf(
            "foreground_wait_seconds" to R.string.settings_foreground_wait,
            "screenshot_retention_days" to R.string.settings_screenshot_retention,
        )
    }
    val initialValues = remember(page) { fields.map { (settings.long(it.first) ?: 0L).toString() } }
    val values = remember(page) { mutableStateListOf(*initialValues.toTypedArray()) }
    var saving by remember(page) { mutableStateOf(false) }
    val parsed = fields.indices.map { index ->
        val raw = values[index]
        val max = if (fields[index].first in U32_SETTINGS) UInt.MAX_VALUE.toLong() else Long.MAX_VALUE
        if (raw.isNotEmpty() && raw.all(Char::isDigit)) raw.toLongOrNull()?.takeIf { it in 0L..max } else null
    }
    val allValid = parsed.all { it != null }
    val dirty = fields.indices.any { parsed[it] != (settings.long(fields[it].first) ?: 0L) || values[it] != (settings.long(fields[it].first) ?: 0L).toString() }
    val leave = rememberLeaveGuard(dirty, back)
    Page(
        title,
        leave,
        viewModel,
        actions = {
            TextButton(
                enabled = dirty && allValid && !saving,
                onClick = {
                    if (saving) return@TextButton
                    saving = true
                    viewModel.saveSettings(
                        fields.mapIndexed { index, (key, _) -> key to JsonPrimitive(parsed[index]!!) }.toMap(),
                    ) { saved ->
                        saving = false
                        if (saved) back()
                    }
                },
            ) { Text(stringResource(R.string.action_save)) }
        },
    ) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            fields.forEachIndexed { index, (key, label) ->
                val max = if (key in U32_SETTINGS) UInt.MAX_VALUE.toLong() else Long.MAX_VALUE
                NumberField(
                    stringResource(label),
                    values[index],
                    Modifier.fillMaxWidth(),
                    supporting = state.defaults?.long(key)?.let { stringResource(R.string.settings_default_value, it) },
                    maxValue = max,
                ) { values[index] = it }
            }
        }
    }
}

/** Dedicated storage breakdown and cleanup page (ui.md §4), separate from parameter forms. */
@Composable
fun StoragePage(viewModel: SettingsViewModel, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { viewModel.loadStorage() }
    val usage = state.storage
    val context = LocalContext.current
    val size = { bytes: Long -> Formatter.formatShortFileSize(context, bytes) }
    var confirming by remember { mutableStateOf<Pair<String, String>?>(null) }
    Page(stringResource(R.string.settings_storage), back, viewModel) {
        Column(Modifier.verticalScroll(rememberScrollState())) {
            if (usage == null && state.storageError != null) {
                Text(
                    state.storageError!!,
                    color = MaterialTheme.colorScheme.error,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                )
                TextButton(onClick = viewModel::loadStorage, modifier = Modifier.padding(horizontal = 12.dp)) {
                    Text(stringResource(R.string.settings_retry))
                }
            } else {
                listOf(
                    "screenshots" to R.string.storage_screenshots,
                    "attachments" to R.string.storage_attachments,
                    "conversations" to R.string.storage_conversations,
                    "runtime_cache" to R.string.storage_runtime_cache,
                ).forEach { (kind, label) ->
                    val entry = usage?.obj(kind)
                    val bytes = entry?.long("bytes") ?: 0
                    val files = entry?.long("files")?.toInt() ?: 0
                    val name = stringResource(label)
                    ListItem(
                        headlineContent = { Text(name) },
                        supportingContent = {
                            Text(
                                when {
                                    entry == null -> "…"
                                    kind == "conversations" -> stringResource(R.string.storage_conversation_count, size(bytes), files)
                                    kind == "runtime_cache" -> stringResource(R.string.storage_runtime_cache_note, size(bytes))
                                    else -> stringResource(R.string.storage_file_count, size(bytes), files)
                                },
                            )
                        },
                        trailingContent = {
                            // The Runtime's cache expires by itself; its files may belong to a running task.
                            if (kind != "runtime_cache") {
                                TextButton(
                                    onClick = { confirming = kind to name },
                                    enabled = files > 0 && state.clearingStorage == null,
                                ) {
                                    Text(stringResource(R.string.storage_clear))
                                }
                            }
                        },
                    )
                }
            }
            Spacer(Modifier.padding(16.dp))
        }
    }
    val cleared = stringResource(R.string.storage_cleared)
    val clearedSkipping = stringResource(R.string.storage_cleared_skipping)
    confirming?.let { (kind, name) ->
        AlertDialog(
            onDismissRequest = { confirming = null },
            title = { Text(stringResource(R.string.storage_clear_title, name)) },
            text = { Text(stringResource(R.string.storage_clear_body)) },
            confirmButton = {
                TextButton(onClick = {
                    confirming = null
                    viewModel.clearStorage(kind) { removed, skipped ->
                        if (skipped > 0) clearedSkipping.format(size(removed), skipped) else cleared.format(size(removed))
                    }
                }) { Text(stringResource(R.string.storage_clear)) }
            },
            dismissButton = { TextButton(onClick = { confirming = null }) { Text(stringResource(R.string.action_cancel)) } },
        )
    }
}

/** A model failure class in the user's words (architecture.md §4.1). */
@Composable
@ReadOnlyComposable
internal fun causeText(cause: String?): String = stringResource(CAUSE_TEXTS[cause] ?: CAUSE_UNKNOWN)
