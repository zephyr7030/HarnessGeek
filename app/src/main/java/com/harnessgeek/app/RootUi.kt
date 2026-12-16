package com.harnessgeek.app

import androidx.compose.animation.ContentTransform
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.lifecycle.viewmodel.navigation3.rememberViewModelStoreNavEntryDecorator
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import androidx.navigation3.runtime.rememberSaveableStateHolderNavEntryDecorator
import androidx.navigation3.ui.NavDisplay
import androidx.compose.ui.res.stringResource
import com.harnessgeek.ui.maintenance.DiagnosticsExportAction
import com.harnessgeek.ui.maintenance.MaintenanceRecoveryRoute
import com.harnessgeek.ui.maintenance.MaintenanceViewModel
import com.harnessgeek.ui.maintenance.rememberDiagnosticsExport
import com.harnessgeek.ui.maintenance.RuntimeResetAction
import com.harnessgeek.ui.settings.LicensesRoute
import com.harnessgeek.ui.theme.HarnessGeekTheme
import androidx.navigationevent.NavigationEvent
import kotlinx.coroutines.flow.StateFlow
import kotlinx.serialization.Serializable

@Serializable data object Chat : NavKey
@Serializable data object Settings : NavKey
@Serializable data class SettingsSub(val page: SettingsPage) : NavKey
@Serializable data class ProviderEdit(val name: String? = null) : NavKey
@Serializable data class AgentDefinitionEdit(val name: String?) : NavKey
@Serializable data class SkillDefinition(val name: String) : NavKey
@Serializable data class Diff(val sessionId: String, val seqs: List<Long>) : NavKey
@Serializable data object MaintenanceRecovery : NavKey

/**
 * A child page slides in from the right over its parent, which stays where it is: moving the
 * conversation would move its WebView every frame (ui.md §1).
 */
private val PushTransition = ContentTransform(
    targetContentEnter = slideInHorizontally(Motion.enter(Motion.LONG)) { width -> width },
    // Fully opaque for the whole slide, so the parent stays visible beneath the incoming page.
    initialContentExit = fadeOut(Motion.enter(Motion.LONG), targetAlpha = 1f),
    targetContentZIndex = 1f,
)

/** Going back slides the child page out to the right, uncovering the page beneath. */
private val PopTransition = ContentTransform(
    targetContentEnter = EnterTransition.None,
    initialContentExit = slideOutHorizontally(Motion.exit(Motion.LONG)) { width -> width },
    targetContentZIndex = -1f,
)

/** A back gesture from the right edge slides the page out to the left, the way the finger goes. */
private val PopLeftTransition = ContentTransform(
    targetContentEnter = EnterTransition.None,
    initialContentExit = slideOutHorizontally(Motion.exit(Motion.LONG)) { width -> -width },
    targetContentZIndex = -1f,
)

/** The conversation is the main page; settings and its pages, diffs and tasks open over it (ui.md §1). */
@Composable
fun RootUi(
    root: RootViewModel,
    chat: ChatViewModel,
    settings: SettingsViewModel,
    graph: AppGraph,
    notificationSession: StateFlow<String?>,
    notificationOpened: (String) -> Unit,
) {
    val state by root.state.collectAsStateWithLifecycle()
    val requestedSession by notificationSession.collectAsStateWithLifecycle()
    val update by root.update.collectAsStateWithLifecycle()
    HarnessGeekTheme(isSystemInDarkTheme()) {
        val backStack = rememberNavBackStack(Chat)
        // Every way back (button, system back, predictive back) comes here; changes made in
        // settings reach the conversation page when it shows again.
        val back: () -> Unit = {
            if (backStack.size > 1) {
                backStack.removeLastOrNull()
                if (backStack.lastOrNull() == Chat) chat.refresh()
            }
        }
        LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { root.recheck() }
        // MaintenanceRecovery is the bootstrap root exactly while a maintenance blocker exists.
        LaunchedEffect(state.maintenance?.recoveryRequired) {
            val required = state.maintenance?.recoveryRequired
            if (required == true && backStack.lastOrNull() != MaintenanceRecovery) {
                backStack.clear()
                backStack.add(MaintenanceRecovery)
            } else if (required == false && backStack.lastOrNull() == MaintenanceRecovery) {
                backStack.clear()
                backStack.add(Chat)
            }
        }
        LaunchedEffect(requestedSession, state.ready, state.maintenance?.recoveryRequired) {
            val sessionId = requestedSession ?: return@LaunchedEffect
            if (!state.ready || state.maintenance?.recoveryRequired == true) return@LaunchedEffect
            if (backStack.size != 1 || backStack.firstOrNull() != Chat) {
                backStack.clear()
                backStack.add(Chat)
            }
            chat.open(sessionId)
            notificationOpened(sessionId)
        }
        NavDisplay(
            backStack = backStack,
            onBack = back,
            entryDecorators = listOf(
                rememberSaveableStateHolderNavEntryDecorator(),
                rememberViewModelStoreNavEntryDecorator(),
            ),
            transitionSpec = { PushTransition },
            popTransitionSpec = { PopTransition },
            predictivePopTransitionSpec = { edge -> if (edge == NavigationEvent.EDGE_RIGHT) PopLeftTransition else PopTransition },
            entryProvider = entryProvider {
                entry<Chat> {
                    if (!state.ready) {
                        chat.setVisible(false)
                        val maintenance = viewModel { MaintenanceViewModel(graph.connection, graph.diagnosticsExporter) }
                        val exporting by maintenance.state.collectAsStateWithLifecycle()
                        BackendGate(
                            state = state,
                            recheck = root::recheck,
                            export = rememberDiagnosticsExport(maintenance),
                            exportError = exporting.exportError,
                            exported = exporting.exported,
                        )
                        return@entry
                    }
                    val lifecycleOwner = LocalLifecycleOwner.current
                    val isTop = backStack.lastOrNull() == Chat
                    DisposableEffect(lifecycleOwner, isTop) {
                        fun updateVisibility() {
                            chat.setVisible(isTop && lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))
                        }
                        val observer = LifecycleEventObserver { _, _ -> updateVisibility() }
                        lifecycleOwner.lifecycle.addObserver(observer)
                        updateVisibility()
                        onDispose {
                            lifecycleOwner.lifecycle.removeObserver(observer)
                            chat.setVisible(false)
                        }
                    }
                    ChatRoute(
                        viewModel = chat,
                        updatePending = update?.pending == true,
                        openSettings = { backStack.add(Settings) },
                        openProviders = {
                            backStack.add(Settings)
                            backStack.add(SettingsSub(SettingsPage.Providers))
                        },
                        openDiff = { sessionId, seqs -> backStack.add(Diff(sessionId, seqs)) },
                    )
                }
                entry<Settings> {
                    val maintenance = viewModel { MaintenanceViewModel(graph.connection, graph.diagnosticsExporter) }
                    SettingsHome(
                        settings,
                        graph.versionName,
                        update = update,
                        installUpdate = root::installUpdate,
                        checkUpdate = root::checkUpdate,
                        open = { backStack.add(SettingsSub(it)) },
                        back = back,
                    ) {
                        DiagnosticsExportAction(
                            maintenance,
                            defaultSupporting = stringResource(R.string.settings_export_diagnostics_summary),
                        )
                        RuntimeResetAction(
                            maintenance,
                            onReset = settings::loadStorage,
                            supporting = stringResource(R.string.settings_reset_backend_summary),
                        )
                    }
                }
                entry<SettingsSub> { key ->
                    when (key.page) {
                        SettingsPage.Providers -> ProvidersPage(settings, edit = { backStack.add(ProviderEdit(it)) }, back = back)
                        SettingsPage.DefaultModel -> ModelChoicePage(settings, "default_model", back)
                        SettingsPage.SummaryModel -> ModelChoicePage(settings, "summary_model", back)
                        SettingsPage.Agents -> AgentsPage(settings, edit = { backStack.add(AgentDefinitionEdit(it)) }, back = back)
                        SettingsPage.Skills -> SkillsPage(settings, open = { backStack.add(SkillDefinition(it)) }, back = back)
                        SettingsPage.Context -> NumbersPage(settings, key.page, back)
                        SettingsPage.Run -> NumbersPage(settings, key.page, back)
                        SettingsPage.Storage -> StoragePage(settings, back)
                        SettingsPage.Licenses -> LicensesRoute(graph.licenses, notices = { graph.thirdPartyNotices }, back = back)
                    }
                }
                entry<ProviderEdit> { key -> ProviderEditor(settings, key.name, back) }
                entry<AgentDefinitionEdit> { key ->
                    CatalogDocumentPage(viewModel { CatalogDocumentViewModel(settings, key.name, skill = false) }, settings, back)
                }
                entry<SkillDefinition> { key ->
                    CatalogDocumentPage(viewModel { CatalogDocumentViewModel(settings, key.name, skill = true) }, settings, back)
                }
                entry<Diff> { key -> DiffPage(chat, key.sessionId, key.seqs, back) }
                entry<MaintenanceRecovery> {
                    MaintenanceRecoveryRoute(viewModel { MaintenanceViewModel(graph.connection, graph.diagnosticsExporter) }) {
                        // Successful recovery re-evaluates the main page instead of creating a second stack.
                        root.refreshMaintenance()
                        backStack.clear()
                        backStack.add(Chat)
                    }
                }
            },
        )
    }
}
