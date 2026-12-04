package com.harnessgeek.app

import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Checkbox
import android.text.format.Formatter
import android.content.Intent
import java.io.IOException
import android.net.Uri
import androidx.annotation.StringRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.ExposedDropdownMenuAnchorType
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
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
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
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
    /** `storage.usage`: bytes and files of each kind HarnessGeek keeps. */
    val storage: JsonObject? = null,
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

    fun load() {
        viewModelScope.launch {
            writes.withLock {
                attempt {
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
                        storage = state.value.storage,
                    )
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

    internal fun importSkill(reader: AttachmentReader, uri: Uri) {
        if (importingSkill) return
        importingSkill = true
        viewModelScope.launch {
            try {
                writes.withLock {
                    attempt {
                        SkillImporter(connection, reader).install(uri)
                        reloadCatalog()
                    }
                }
            } finally {
                importingSkill = false
            }
        }
    }

    private suspend fun reloadCatalog() {
        val agents = ChatViewModel.parseAgents(connection.call("agents.list"))
        val skills = parseSkills(connection.call("skills.list"))
        mutableState.update { it.copy(agents = agents, skills = skills) }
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
            attempt {
                val usage = connection.call("storage.usage")
                mutableState.update { it.copy(storage = usage) }
            }
        }
    }

    /** Clears one kind; [report] gets the bytes removed and the running conversations skipped. */
    fun clearStorage(kind: String, report: (Long, Int) -> String) {
        viewModelScope.launch {
            attempt {
                val result = connection.call("storage.clear", buildJsonObject { put("kind", kind) })
                val removed = result.obj("removed")?.long("bytes") ?: 0
                mutableMessages.trySend(report(removed, result.long("skipped_running")?.toInt() ?: 0))
                mutableState.update { it.copy(storage = connection.call("storage.usage")) }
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
            }
            done(models, null, null)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            done(null, null, if (failure is LinkRefusal) failure.reason.ifEmpty { failure.code } else failure.message ?: failure.toString())
        }
    }

    /**
     * Settings and providers are each written whole, so writes go one at a time, each computed
     * from what the one before it saved: two quick changes cannot overwrite each other.
     */
    private val writes = Mutex()

    /** Writes the whole settings object with [changes] applied; `null` clears a field. */
    fun saveSettings(changes: Map<String, JsonElement>, done: () -> Unit = {}) = updateSettings({ changes }, done)

    private fun updateSettings(change: (JsonObject) -> Map<String, JsonElement>, done: () -> Unit) {
        viewModelScope.launch {
            writes.withLock {
                val current = state.value.settings ?: return@withLock
                val next = JsonObject(current + change(current))
                attempt {
                    connection.call("settings.set", buildJsonObject { put("settings", next) })
                    mutableState.update { it.copy(settings = next) }
                    done()
                }
            }
        }
    }

    fun setSkill(name: String, enabled: Boolean) {
        updateSettings({ current ->
            val disabled = current.strings("disabled_skills").toMutableSet()
            if (enabled) disabled -= name else disabled += name
            mapOf("disabled_skills" to buildJsonArray { disabled.sorted().forEach { add(JsonPrimitive(it)) } })
        }) {
            mutableState.update { state -> state.copy(skills = state.skills.map { if (it.name == name) it.copy(enabled = enabled) else it }) }
        }
    }

    /** Replaces provider [index] (or appends at -1, or removes when [draft] is null) and saves all. */
    fun saveProvider(index: Int, draft: ProviderDraft?, done: () -> Unit) = viewModelScope.launch {
        writes.withLock {
            val current = state.value.providers
            val drafts = current.map { ProviderDraft(it.name, it.name, it.protocol, it.baseUrl, "", it.apiKeySet, it.models) }.toMutableList()
            when {
                draft == null -> drafts.removeAt(index)
                index < 0 -> drafts += draft
                else -> drafts[index] = draft
            }
            attempt {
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
                mutableState.update { it.copy(providers = ChatViewModel.parseProviders(connection.call("providers.get"))) }
                done()
            }
        }
    }

    private suspend fun attempt(block: suspend () -> Unit) {
        try {
            block()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            mutableMessages.trySend(catalogFailure(failure))
        }
    }
}

/** The pages under settings (ui.md §4). */
enum class SettingsPage {
    Providers, DefaultModel, SummaryModel, Agents, Skills, Context, Run, About, Licenses,
}

@Composable
@OptIn(ExperimentalMaterial3Api::class)
internal fun Page(title: String, back: () -> Unit, viewModel: SettingsViewModel, actions: @Composable () -> Unit = {}, content: @Composable () -> Unit) {
    val snackbar = remember { SnackbarHostState() }
    LaunchedEffect(viewModel) { viewModel.messages.collect { snackbar.showSnackbar(it) } }
    Scaffold(
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            TopAppBar(
                title = { Text(title) },
                navigationIcon = { IconButton(onClick = back) { Icon(Icons.AutoMirrored.Outlined.ArrowBack, stringResource(R.string.action_back)) } },
                actions = { actions() },
            )
        },
    ) { padding -> Column(Modifier.fillMaxSize().padding(padding)) { content() } }
}

@Composable
private fun Group(@StringRes title: Int) {
    Text(
        stringResource(title),
        style = MaterialTheme.typography.labelLarge,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(start = 16.dp, top = 20.dp, bottom = 4.dp),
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

@Composable
fun SettingsHome(viewModel: SettingsViewModel, versionName: String, open: (SettingsPage) -> Unit, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { viewModel.load() }
    val context = LocalContext.current
    val browse = { url: String -> context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
    val notSet = stringResource(R.string.settings_not_set)
    Page(stringResource(R.string.settings_title), back, viewModel) {
        Column(Modifier.verticalScroll(rememberScrollState())) {
            Group(R.string.settings_group_models)
            Entry(stringResource(R.string.settings_providers), state.providers.joinToString { it.name }.ifEmpty { notSet }) { open(SettingsPage.Providers) }
            Entry(stringResource(R.string.settings_default_model), state.settings?.text("default_model") ?: stringResource(R.string.settings_default_model_unset)) {
                open(SettingsPage.DefaultModel)
            }
            // No summary model entry: summaries use the conversation's own model (owner, 2026-12-02).
            // The SummaryModel page stays for when it returns.
            Group(R.string.settings_group_agents)
            Entry(stringResource(R.string.settings_agents), state.agents.joinToString { it.name }) { open(SettingsPage.Agents) }
            Entry(stringResource(R.string.settings_skills), stringResource(R.string.settings_skills_count, state.skills.count { it.enabled })) { open(SettingsPage.Skills) }
            Group(R.string.settings_group_context)
            Entry(stringResource(R.string.settings_context)) { open(SettingsPage.Context) }
            Group(R.string.settings_group_run)
            Entry(stringResource(R.string.settings_run)) { open(SettingsPage.Run) }
            ListItem(
                headlineContent = { Text(stringResource(R.string.settings_notifications)) },
                trailingContent = {
                    Switch(
                        checked = state.settings?.bool("notifications") ?: true,
                        enabled = state.settings != null,
                        onCheckedChange = { viewModel.saveSettings(mapOf("notifications" to JsonPrimitive(it))) },
                    )
                },
            )
            Group(R.string.settings_group_about)
            Entry(stringResource(R.string.settings_version), versionName) { open(SettingsPage.About) }
            Entry(stringResource(R.string.settings_licenses)) { open(SettingsPage.Licenses) }
            Entry(stringResource(R.string.settings_homepage), "github.com/${BuildConfig.GITHUB_OWNER}/${BuildConfig.GITHUB_REPO}") {
                browse("https://github.com/${BuildConfig.GITHUB_OWNER}/${BuildConfig.GITHUB_REPO}")
            }
            Entry(stringResource(R.string.settings_support), stringResource(R.string.settings_support_detail)) { browse("https://ko-fi.com/zephyr7030") }
            Spacer(Modifier.padding(16.dp))
        }
    }
}

@Composable
fun ProvidersPage(viewModel: SettingsViewModel, edit: (Int) -> Unit, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    Page(
        stringResource(R.string.settings_providers),
        back,
        viewModel,
        actions = { IconButton(onClick = { edit(-1) }) { Icon(Icons.Outlined.Add, stringResource(R.string.settings_provider_add)) } },
    ) {
        if (state.providers.isEmpty()) {
            Text(stringResource(R.string.settings_providers_empty), modifier = Modifier.padding(16.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        LazyColumn {
            items(state.providers.size) { index ->
                val provider = state.providers[index]
                Entry(provider.name, "${protocolLabel(provider.protocol)} · ${provider.models.joinToString { it.name }}") { edit(index) }
            }
        }
    }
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
@OptIn(ExperimentalMaterial3Api::class)
fun ProviderEditor(viewModel: SettingsViewModel, index: Int, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val existing = state.providers.getOrNull(index)
    var name by remember { mutableStateOf(existing?.name.orEmpty()) }
    var protocol by remember { mutableStateOf(existing?.protocol ?: "openai") }
    var baseUrl by remember { mutableStateOf(existing?.baseUrl.orEmpty()) }
    var apiKey by remember { mutableStateOf("") }
    val models = remember { mutableStateListOf<ModelSpec>().apply { addAll(existing?.models.orEmpty()) } }
    var deleting by remember { mutableStateOf(false) }
    var lookup by remember { mutableStateOf<ModelLookup?>(null) }
    var fetchFailure by remember { mutableStateOf<Pair<String?, String?>?>(null) }
    var offered by remember { mutableStateOf<List<ModelSpec>?>(null) }
    var selected by remember { mutableStateOf(index >= 0) }
    var custom by remember { mutableStateOf(index >= 0) }
    val needsKey = existing == null || !existing.apiKeySet
    val addressValid = baseUrl.startsWith("https://") || baseUrl.startsWith("http://")
    val duplicate = state.providers.any { it.name == name && it.name != existing?.name }
    val valid = name.isNotBlank() && '/' !in name && !duplicate && addressValid &&
        models.all { it.name.isNotBlank() && !it.limitsConflict } &&
        models.map { it.name }.toSet().size == models.size && (!needsKey || apiKey.isNotEmpty())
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
    if (!selected) {
        Page(stringResource(R.string.settings_provider_add), back, viewModel) {
            LazyColumn {
                items(ProviderPresets, key = { it.name }) { preset ->
                    Entry(preset.name, protocolLabel(preset.protocol)) {
                        name = preset.name
                        protocol = preset.protocol
                        baseUrl = preset.url
                        selected = true
                    }
                }
                item { Entry(stringResource(R.string.provider_custom)) { custom = true; selected = true } }
            }
        }
        return
    }
    Page(
        existing?.name ?: stringResource(R.string.settings_provider_add),
        back,
        viewModel,
        actions = {
            if (existing != null) IconButton(onClick = { deleting = true }) { Icon(Icons.Outlined.Delete, stringResource(R.string.chat_delete)) }
            TextButton(enabled = valid, onClick = {
                viewModel.saveProvider(
                    index,
                    ProviderDraft(existing?.name, name.trim(), protocol, baseUrl.trim(), apiKey, existing?.apiKeySet ?: false, models.toList()),
                    back,
                )
            }) { Text(stringResource(R.string.action_save)) }
        },
    ) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            EditableValue(stringResource(R.string.provider_name), name, { name = it.trim() })
            if (duplicate) {
                Text(stringResource(R.string.provider_duplicate_name), color = MaterialTheme.colorScheme.error)
            }
            if (custom) {
                SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
                    PROTOCOLS.forEachIndexed { position, value ->
                        SegmentedButton(
                            selected = protocol == value,
                            onClick = {
                                protocol = value
                                lookup = null
                                models.replaceAll { if (it.thinking in THINKING_STYLES.getValue(value)) it else it.copy(thinking = "none") }
                            },
                            shape = SegmentedButtonDefaults.itemShape(position, PROTOCOLS.size),
                        ) { Text(protocolLabel(value)) }
                    }
                }
                EditableValue(
                    stringResource(R.string.provider_base_url),
                    baseUrl,
                    { baseUrl = it.trim(); lookup = null },
                    supporting = stringResource(when (protocol) {
                        "anthropic" -> R.string.provider_base_url_anthropic
                        "gemini" -> R.string.provider_base_url_gemini
                        else -> R.string.provider_base_url_openai
                    }),
                    keyboardType = KeyboardType.Uri,
                    valid = { it.trim().startsWith("https://") || it.trim().startsWith("http://") },
                )
            }
            EditableValue(
                stringResource(R.string.provider_api_key),
                apiKey,
                { key ->
                    apiKey = key.trim()
                    if (index < 0 && addressValid) fetch(apiKey) else lookup = null
                },
                display = if (apiKey.isNotEmpty() || !needsKey) "••••••••" else "",
                supporting = stringResource(if (needsKey && apiKey.isEmpty()) R.string.provider_api_key_required else R.string.provider_api_key_kept),
                keyboardType = KeyboardType.Password,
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
            models.forEachIndexed { position, model ->
                ModelEditor(model, protocol, change = { models[position] = it }, remove = { models.removeAt(position) })
            }
        }
    }
    offered?.let { list ->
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
    if (deleting && existing != null) {
        AlertDialog(
            onDismissRequest = { deleting = false },
            title = { Text(stringResource(R.string.provider_delete_title)) },
            text = { Text(existing.name) },
            confirmButton = {
                TextButton(onClick = {
                    deleting = false
                    viewModel.saveProvider(index, null, back)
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
        LazyColumn(Modifier.navigationBarsPadding()) {
            items(offered, key = { it.name }) { model ->
                val added = model.name in present
                val checked = added || model.name in chosen
                ListItem(
                    headlineContent = { Text(model.name) },
                    supportingContent = {
                        val limits = if (model.limitsValid) {
                            stringResource(R.string.provider_model_limits, model.contextWindow / 1000, model.maxOutput / 1000)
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

@Composable
@OptIn(ExperimentalMaterial3Api::class)
private fun ModelEditor(model: ModelSpec, protocol: String, change: (ModelSpec) -> Unit, remove: () -> Unit) {
    var styles by remember { mutableStateOf(false) }
    OutlinedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                EditableValue(stringResource(R.string.model_name), model.name, { change(model.copy(name = it.trim())) }, Modifier.weight(1f))
                IconButton(onClick = remove) { Icon(Icons.Outlined.Delete, stringResource(R.string.chat_delete)) }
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
                NumberField(stringResource(R.string.model_context_window), model.contextWindow, Modifier.weight(1f)) { change(model.copy(contextWindow = it)) }
                NumberField(stringResource(R.string.model_max_output), model.maxOutput, Modifier.weight(1f)) { change(model.copy(maxOutput = it)) }
            }
            // The daemon refuses limits like these; saying which model keeps the user from hunting for it.
            if (!model.limitsValid) {
                Text(
                    stringResource(if (model.limitsConflict) R.string.model_limits_invalid else R.string.provider_model_limits_unknown),
                    color = if (model.limitsConflict) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
    }
}

@Composable
private fun NumberField(label: String, value: Long, modifier: Modifier = Modifier, supporting: String? = null, change: (Long) -> Unit) {
    EditableValue(
        label,
        value.toString(),
        { change(it.toLong()) },
        modifier,
        supporting,
        keyboardType = KeyboardType.Number,
        valid = { it.all(Char::isDigit) && it.toLongOrNull() != null },
    )
}

/** Picks the default or summary model; unset follows the daemon's fallback. */
@Composable
fun ModelChoicePage(viewModel: SettingsViewModel, field: String, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val current = state.settings?.text(field)
    val title = stringResource(if (field == "default_model") R.string.settings_default_model else R.string.settings_summary_model)
    val unset = stringResource(if (field == "default_model") R.string.settings_default_model_unset else R.string.settings_summary_model_unset)
    Page(title, back, viewModel) {
        LazyColumn {
            item {
                ChoiceRow(unset, current == null) { viewModel.saveSettings(mapOf(field to JsonNull), back) }
            }
            state.providers.forEach { provider ->
                items(provider.availableModels, key = { "${provider.name}/${it.name}" }) { model ->
                    val reference = "${provider.name}/${model.name}"
                    ChoiceRow(reference, current == reference) { viewModel.saveSettings(mapOf(field to JsonPrimitive(reference)), back) }
                }
            }
        }
    }
}

@Composable
private fun ChoiceRow(label: String, selected: Boolean, choose: () -> Unit) {
    ListItem(
        headlineContent = { Text(label) },
        leadingContent = { RadioButton(selected = selected, onClick = choose) },
        modifier = Modifier.clickable(onClick = choose),
    )
}

/** A page of number settings, each showing its default (ui.md §4). */
@Composable
fun NumbersPage(viewModel: SettingsViewModel, page: SettingsPage, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val settings = state.settings ?: return Page(stringResource(R.string.settings_title), back, viewModel) {}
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
    val values = remember(settings) { mutableStateListOf(*fields.map { settings.long(it.first) ?: 0 }.toTypedArray()) }
    Page(
        stringResource(if (page == SettingsPage.Context) R.string.settings_context else R.string.settings_run),
        back,
        viewModel,
        actions = {
            TextButton(onClick = {
                viewModel.saveSettings(fields.mapIndexed { index, (key, _) -> key to JsonPrimitive(values[index]) }.toMap(), back)
            }) { Text(stringResource(R.string.action_save)) }
        },
    ) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            fields.forEachIndexed { index, (key, label) ->
                NumberField(
                    stringResource(label),
                    values[index],
                    Modifier.fillMaxWidth(),
                    supporting = state.defaults?.long(key)?.let { stringResource(R.string.settings_default_value, it) },
                ) { values[index] = it }
            }
            if (page == SettingsPage.Run) StorageSection(viewModel, state.storage)
        }
    }
}

/** What HarnessGeek keeps on the phone, each kind with its size and a way to clear it. */
@Composable
private fun StorageSection(viewModel: SettingsViewModel, usage: JsonObject?) {
    LaunchedEffect(Unit) { viewModel.loadStorage() }
    val context = LocalContext.current
    val size = { bytes: Long -> Formatter.formatShortFileSize(context, bytes) }
    var confirming by remember { mutableStateOf<Pair<String, String>?>(null) }
    Text(
        stringResource(R.string.storage_title),
        style = MaterialTheme.typography.labelLarge,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(top = 16.dp),
    )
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
                    TextButton(onClick = { confirming = kind to name }, enabled = files > 0) {
                        Text(stringResource(R.string.storage_clear))
                    }
                }
            },
        )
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
internal fun causeText(cause: String?): String = stringResource(
    when (cause) {
        "rate_limit" -> R.string.cause_rate_limit
        "quota" -> R.string.cause_quota
        "auth" -> R.string.cause_auth
        "content_filter" -> R.string.cause_content_filter
        "model_not_found" -> R.string.cause_model_not_found
        "context_overflow" -> R.string.cause_context_overflow
        "invalid_request" -> R.string.cause_invalid_request
        "overloaded" -> R.string.cause_overloaded
        "network" -> R.string.cause_network
        "unreachable" -> R.string.cause_unreachable
        "timeout" -> R.string.cause_timeout
        "stream" -> R.string.cause_stream
        "bad_output" -> R.string.cause_bad_output
        else -> R.string.cause_unknown
    },
)
