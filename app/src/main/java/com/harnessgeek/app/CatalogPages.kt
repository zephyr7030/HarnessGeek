package com.harnessgeek.app

import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

internal data class CatalogDocument(val text: String, val builtin: Boolean)

internal class CatalogDocumentViewModel(
    private val settings: SettingsViewModel,
    val name: String?,
    val skill: Boolean,
) : ViewModel() {
    val input = TextFieldState()
    var document by mutableStateOf<CatalogDocument?>(null)
        private set
    var failure by mutableStateOf<String?>(null)
        private set
    var saving by mutableStateOf(false)
        private set
    val changed: Boolean get() = !input.text.contentEquals(document?.text.orEmpty())

    init {
        load()
    }

    fun load() {
        failure = null
        viewModelScope.launch {
            try {
                val loaded = name?.let { settings.readCatalogDocument(it, skill) }
                    ?: CatalogDocument("---\nname: \"\"\ndescription: \"\"\n---\n", builtin = false)
                input.setTextAndPlaceCursorAtEnd(loaded.text)
                document = loaded
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                failure = failureText(error)
            }
        }
    }

    fun save(done: () -> Unit) {
        val original = document ?: return
        if (skill || saving) return
        saving = true
        failure = null
        viewModelScope.launch {
            try {
                settings.saveAgent(name, original, input.text.toString())
                done()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                failure = failureText(error)
            } finally {
                saving = false
            }
        }
    }
}

@Composable
internal fun AgentsPage(viewModel: SettingsViewModel, edit: (String?) -> Unit, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { viewModel.ensureLoaded() }
    val builtin = stringResource(R.string.settings_builtin)
    var delete by remember { mutableStateOf<String?>(null) }
    Page(stringResource(R.string.settings_agents), back, viewModel, actions = {
        IconButton(onClick = { edit(null) }) {
            Icon(Icons.Outlined.Add, stringResource(R.string.settings_new_agent))
        }
    }) {
        LazyColumn {
            if (state.agentProblems.isNotEmpty()) {
                item(key = "__agent_problems__", contentType = "problems") {
                    CatalogProblemsNotice(state.agentProblems)
                }
            }
            items(state.agents, key = { it.name }, contentType = { "agent" }) { agent ->
                val description = listOfNotNull(
                    builtin.takeIf { agent.builtin }, agent.description.takeIf(String::isNotEmpty), agent.model,
                ).joinToString(" · ")
                ListItem(
                    headlineContent = { Text(agent.name) },
                    supportingContent = description.takeIf(String::isNotEmpty)?.let { { Text(it) } },
                    trailingContent = if (agent.builtin) null else {
                        { CatalogDeleteButton(agent.name) { delete = agent.name } }
                    },
                    modifier = Modifier.clickable { edit(agent.name) },
                )
                HorizontalDivider()
            }
        }
    }
    delete?.let { name ->
        CatalogDeleteDialog(name, close = { delete = null }) { viewModel.deleteCatalogEntry(name, skill = false) }
    }
}

@Composable
internal fun SkillsPage(viewModel: SettingsViewModel, open: (String) -> Unit, back: () -> Unit) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { viewModel.ensureLoaded() }
    val context = LocalContext.current
    val reader = remember(context) { AttachmentReader(context.contentResolver) }
    val importedFormat = stringResource(R.string.settings_skill_imported)
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) viewModel.importSkill(reader, uri) { name -> importedFormat.format(name) }
    }
    val user = stringResource(R.string.settings_user_skill)
    val hasBuiltins = state.skills.any { it.builtin }
    val userSkills = state.skills.filterNot { it.builtin }
    var delete by remember { mutableStateOf<String?>(null) }
    Page(stringResource(R.string.settings_skills), back, viewModel, actions = {
        if (viewModel.importingSkill) {
            CircularProgressIndicator(modifier = Modifier.padding(end = 16.dp).size(20.dp), strokeWidth = 2.dp)
        } else {
            IconButton(onClick = { launcher.launch(arrayOf("application/zip", "application/x-zip-compressed", "application/octet-stream", "text/*")) }) {
                Icon(Icons.Outlined.Add, stringResource(R.string.settings_import_skill))
            }
        }
    }) {
        if (!hasBuiltins && userSkills.isEmpty()) {
            Text(stringResource(R.string.settings_skills_empty), modifier = Modifier.padding(16.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        LazyColumn {
            if (state.skillProblems.isNotEmpty()) {
                item(key = "__skill_problems__", contentType = "problems") {
                    CatalogProblemsNotice(state.skillProblems)
                }
            }
            if (hasBuiltins) {
                item(key = "__system_skills__", contentType = "system-skill") {
                    val disabled = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.38f)
                    ListItem(
                        headlineContent = { Text(stringResource(R.string.settings_system_skills), color = disabled) },
                        supportingContent = { Text(stringResource(R.string.settings_system_skills_summary), color = disabled) },
                    )
                    if (userSkills.isNotEmpty()) HorizontalDivider()
                }
            }
            items(userSkills, key = { it.name }, contentType = { "skill" }) { skill ->
                ListItem(
                    headlineContent = { Text(skill.name) },
                    supportingContent = { Text(listOf(user, skill.description).filter(String::isNotEmpty).joinToString(" · ")) },
                    trailingContent = {
                        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            CatalogDeleteButton(skill.name) { delete = skill.name }
                            Switch(skill.enabled, { viewModel.setSkill(skill.name, it) })
                        }
                    },
                    modifier = Modifier.clickable { open(skill.name) },
                )
                HorizontalDivider()
            }
        }
    }
    delete?.let { name ->
        CatalogDeleteDialog(name, close = { delete = null }) { viewModel.deleteCatalogEntry(name, skill = true) }
    }
}

@Composable
private fun CatalogProblemsNotice(problems: List<String>) {
    Column(Modifier.padding(horizontal = 16.dp, vertical = 10.dp)) {
        Text(
            stringResource(R.string.settings_catalog_problems),
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.error,
        )
        problems.forEach { problem ->
            Text(
                problem,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.padding(top = 4.dp),
            )
        }
    }
    HorizontalDivider()
}

@Composable
private fun CatalogDeleteButton(name: String, delete: () -> Unit) {
    IconButton(onClick = delete) {
        Icon(Icons.Outlined.Delete, stringResource(R.string.settings_delete_definition, name))
    }
}

@Composable
private fun CatalogDeleteDialog(name: String, close: () -> Unit, delete: () -> Unit) {
    AlertDialog(
        onDismissRequest = close,
        title = { Text(stringResource(R.string.settings_delete_definition, name)) },
        confirmButton = {
            TextButton(onClick = { close(); delete() }) { Text(stringResource(R.string.settings_delete)) }
        },
        dismissButton = { TextButton(onClick = close) { Text(stringResource(R.string.action_cancel)) } },
    )
}

@Composable
internal fun CatalogDocumentPage(viewModel: CatalogDocumentViewModel, settings: SettingsViewModel, back: () -> Unit) {
    val loaded = viewModel.document
    val failure = viewModel.failure
    val dirty = loaded != null && !viewModel.skill && viewModel.changed
    val guarded = rememberLeaveGuard(dirty, back)
    val leave = { if (!viewModel.saving) guarded() }
    // While saving the page stays: this handler, composed after the guard's, takes the back key.
    BackHandler(enabled = viewModel.saving) {}
    Page(viewModel.name ?: stringResource(R.string.settings_new_agent), leave, settings, actions = {
        if (loaded != null && !viewModel.skill) {
            TextButton(onClick = { viewModel.save(back) }, enabled = dirty && !viewModel.saving) {
                Text(stringResource(R.string.action_save))
            }
        }
    }) {
        if (failure != null) {
            Text(failure, Modifier.padding(horizontal = 16.dp, vertical = 8.dp), color = MaterialTheme.colorScheme.error)
        }
        when {
            loaded == null && failure == null -> CircularProgressIndicator(Modifier.padding(16.dp))
            loaded == null -> TextButton(onClick = viewModel::load) { Text(stringResource(R.string.settings_retry)) }
            viewModel.skill -> SelectionContainer {
                Text(
                    loaded.text,
                    Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
                    fontFamily = FontFamily.Monospace,
                )
            }
            else -> InputField(
                viewModel.input,
                stringResource(R.string.settings_agent_definition),
                Modifier.fillMaxSize().padding(16.dp),
                lineLimits = TextFieldLineLimits.MultiLine(),
                readOnly = viewModel.saving,
                monospace = true,
            )
        }
    }
}
