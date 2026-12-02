package com.harnessgeek.app

import androidx.compose.animation.ContentTransform
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.lifecycle.viewmodel.navigation3.rememberViewModelStoreNavEntryDecorator
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.entryProvider
import androidx.navigation3.runtime.rememberNavBackStack
import androidx.navigation3.runtime.rememberSaveableStateHolderNavEntryDecorator
import androidx.navigation3.ui.NavDisplay
import com.harnessgeek.ui.automation.AutomationDetailRoute
import com.harnessgeek.ui.automation.AutomationDetailViewModel
import com.harnessgeek.ui.automation.AutomationEditorRoute
import com.harnessgeek.ui.automation.AutomationEditorViewModel
import com.harnessgeek.ui.automation.AutomationListViewModel
import com.harnessgeek.ui.automation.AutomationsRoute
import com.harnessgeek.ui.diagnostics.DiagnosticsRoute
import com.harnessgeek.ui.diagnostics.DiagnosticsViewModel
import com.harnessgeek.ui.maintenance.MaintenanceRecoveryRoute
import com.harnessgeek.ui.maintenance.MaintenanceViewModel
import com.harnessgeek.ui.product.about.ProductInfo
import com.harnessgeek.ui.settings.AboutRoute
import com.harnessgeek.ui.settings.LicensesRoute
import com.harnessgeek.ui.tasks.TaskDetailRoute
import com.harnessgeek.ui.tasks.TaskDetailViewModel
import com.harnessgeek.ui.theme.HarnessGeekTheme
import kotlinx.serialization.Serializable

@Serializable data object Chat : NavKey
@Serializable data object Settings : NavKey
@Serializable data class SettingsSub(val page: SettingsPage) : NavKey
@Serializable data class ProviderEdit(val index: Int) : NavKey
@Serializable data class Diff(val seqs: List<Long>) : NavKey
@Serializable data class TaskDetail(val taskId: String) : NavKey
@Serializable data class AutomationDetail(val automationId: String) : NavKey
@Serializable data class AutomationEditor(val automationId: String? = null) : NavKey
@Serializable data object MaintenanceRecovery : NavKey

private const val PAGE_SLIDE_MILLIS = 300

/** A child page slides in from the right over the page that stays beneath it. */
private val PushTransition = ContentTransform(
    targetContentEnter = slideInHorizontally(tween(PAGE_SLIDE_MILLIS)) { width -> width },
    // Fully opaque for the whole slide, so the parent stays visible beneath the incoming page.
    initialContentExit = fadeOut(tween(PAGE_SLIDE_MILLIS), targetAlpha = 1f),
    targetContentZIndex = 1f,
)

/** Going back slides the child page out to the right, uncovering the page beneath. */
private val PopTransition = ContentTransform(
    targetContentEnter = EnterTransition.None,
    initialContentExit = slideOutHorizontally(tween(PAGE_SLIDE_MILLIS)) { width -> width },
    targetContentZIndex = -1f,
)

/** The conversation is the main page; settings and its pages, diffs and tasks open over it (ui.md §1). */
@Composable
fun RootUi(root: RootViewModel, chat: ChatViewModel, settings: SettingsViewModel, graph: AppGraph) {
    val state by root.state.collectAsStateWithLifecycle()
    HarnessGeekTheme(isSystemInDarkTheme()) {
        val backStack = rememberNavBackStack(Chat)
        val back: () -> Unit = { backStack.removeLastOrNull() }
        LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { root.recheck() }
        // MaintenanceRecovery is the bootstrap root exactly while a maintenance blocker exists.
        LaunchedEffect(state.maintenance?.recoveryRequired) {
            if (state.maintenance?.recoveryRequired == true && backStack.lastOrNull() != MaintenanceRecovery) {
                backStack.clear()
                backStack.add(MaintenanceRecovery)
            }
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
            predictivePopTransitionSpec = { PopTransition },
            entryProvider = entryProvider {
                entry<Chat> {
                    if (!state.ready) {
                        BackendGate(
                            state = state,
                            recheck = root::recheck,
                            clearStranded = root::clearStranded,
                            openDiagnostics = { backStack.add(SettingsSub(SettingsPage.Diagnostics)) },
                        )
                        return@entry
                    }
                    ChatRoute(
                        viewModel = chat,
                        backend = state.backend,
                        openSettings = { backStack.add(Settings) },
                        openBackend = { backStack.add(SettingsSub(SettingsPage.Diagnostics)) },
                        openDiff = { seqs -> backStack.add(Diff(seqs)) },
                    )
                }
                entry<Settings> {
                    SettingsHome(settings, graph.versionName, open = { backStack.add(SettingsSub(it)) }) {
                        // Changes made in settings reach the conversation page at once.
                        chat.refresh()
                        back()
                    }
                }
                entry<SettingsSub> { key ->
                    when (key.page) {
                        SettingsPage.Providers -> ProvidersPage(settings, edit = { backStack.add(ProviderEdit(it)) }, back = back)
                        SettingsPage.DefaultModel -> ModelChoicePage(settings, "default_model", back)
                        SettingsPage.SummaryModel -> ModelChoicePage(settings, "summary_model", back)
                        SettingsPage.Agents -> AgentsPage(settings, back)
                        SettingsPage.Skills -> SkillsPage(settings, back)
                        SettingsPage.Context, SettingsPage.Run -> NumbersPage(settings, key.page, back)
                        SettingsPage.Automations -> AutomationsRoute(
                            viewModel = viewModel { AutomationListViewModel(graph.automations) },
                            openDetail = { id -> backStack.add(AutomationDetail(id)) },
                            openEditor = { backStack.add(AutomationEditor()) },
                            back = back,
                        )
                        SettingsPage.Tasks -> TasksPage(graph.tasks, open = { backStack.add(TaskDetail(it)) }, back = back)
                        SettingsPage.Diagnostics -> DiagnosticsRoute(
                            viewModel = viewModel { DiagnosticsViewModel(graph.diagnosticsExporter) },
                            apkVersion = graph.versionName,
                            back = back,
                        )
                        SettingsPage.About -> AboutRoute(
                            repositoryUrl = ProductInfo.repositoryUrl(BuildConfig.GITHUB_OWNER, BuildConfig.GITHUB_REPO),
                            openLicenses = { backStack.add(SettingsSub(SettingsPage.Licenses)) },
                            back = back,
                        )
                        SettingsPage.Licenses -> LicensesRoute(graph.licenses, notices = { graph.thirdPartyNotices }, back = back)
                    }
                }
                entry<ProviderEdit> { key -> ProviderEditor(settings, key.index, back) }
                entry<Diff> { key -> DiffPage(chat, key.seqs, back) }
                entry<TaskDetail> { key ->
                    TaskDetailRoute(viewModel { TaskDetailViewModel(graph.tasks, key.taskId) }, back)
                }
                entry<AutomationDetail> { key ->
                    AutomationDetailRoute(
                        viewModel = viewModel { AutomationDetailViewModel(graph.automations, key.automationId) },
                        edit = { backStack.add(AutomationEditor(key.automationId)) },
                        openTask = { taskId -> backStack.add(TaskDetail(taskId)) },
                        back = back,
                    )
                }
                entry<AutomationEditor> { key ->
                    AutomationEditorRoute(
                        viewModel = viewModel { AutomationEditorViewModel(graph.automations, key.automationId) },
                        back = back,
                    )
                }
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
