package com.harnessgeek.ui.settings

import android.content.Intent
import android.net.Uri
import android.os.Build
import androidx.annotation.StringRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.core.graphics.drawable.toBitmap
import com.harnessgeek.ui.R
import com.harnessgeek.ui.common.RouteEmpty
import com.harnessgeek.ui.common.RowIcon
import com.harnessgeek.ui.product.about.LicenseEntry

/** Opens a web page; a phone without a browser leaves the tap without effect rather than crashing. */
private fun openLink(context: android.content.Context, url: String) {
    try {
        context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
    } catch (_: android.content.ActivityNotFoundException) {
    }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class)
fun AboutRoute(
    repositoryUrl: String?,
    openLicenses: () -> Unit,
    back: () -> Unit,
) {
    val context = LocalContext.current
    val packageInfo = remember { context.packageManager.getPackageInfo(context.packageName, 0) }
    val icon = remember { context.packageManager.getApplicationIcon(context.packageName).toBitmap().asImageBitmap() }
    Scaffold(
        modifier = Modifier.testTag("route:About"),
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.settings_about)) },
                navigationIcon = { BackButton("route:About", R.string.settings_about, back) },
            )
        },
    ) { padding ->
        LazyColumn(Modifier.fillMaxSize().padding(padding)) {
            item {
                ListItem(
                    headlineContent = { Text(stringResource(R.string.app_name), style = MaterialTheme.typography.titleLarge) },
                    supportingContent = { Text("${packageInfo.versionName} (${packageInfo.longVersionCode})") },
                    leadingContent = { Image(icon, contentDescription = null, modifier = Modifier.size(56.dp)) },
                    modifier = Modifier.testTag("about:app"),
                )
            }
            item {
                ListItem(
                    headlineContent = { Text(stringResource(R.string.about_android_support)) },
                    supportingContent = {
                        Text("${stringResource(R.string.about_abi)}  ${Build.SUPPORTED_ABIS.firstOrNull().orEmpty()}")
                    },
                    leadingContent = { RowIcon(R.drawable.ic_android) },
                    modifier = Modifier.testTag("about:platform"),
                )
            }
            item {
                ListItem(
                    headlineContent = { Text(stringResource(R.string.about_licenses)) },
                    leadingContent = { RowIcon(R.drawable.ic_description) },
                    modifier = Modifier.clickable(onClick = openLicenses).testTag("about:licenses"),
                )
            }
            repositoryUrl?.let { url ->
                item {
                    ListItem(
                        headlineContent = { Text(stringResource(R.string.about_repository)) },
                        supportingContent = { Text(url) },
                        leadingContent = { RowIcon(R.drawable.ic_code) },
                        modifier = Modifier
                            .clickable { openLink(context, url) }
                            .testTag("about:repository"),
                    )
                }
            }
        }
    }
}

@Composable
@OptIn(ExperimentalMaterial3Api::class)
fun LicensesRoute(entries: List<LicenseEntry>, notices: () -> String, back: () -> Unit) {
    var showingNotices by rememberSaveable { mutableStateOf(false) }
    Scaffold(
        modifier = Modifier.testTag("route:Licenses"),
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.licenses_title)) },
                navigationIcon = { BackButton("route:Licenses", R.string.licenses_title, back) },
            )
        },
    ) { padding ->
        LazyColumn(Modifier.fillMaxSize().padding(padding)) {
            item {
                ListItem(
                    headlineContent = { Text(stringResource(R.string.about_third_party_notices)) },
                    leadingContent = { Icon(painterResource(R.drawable.ic_description), contentDescription = null) },
                    modifier = Modifier.clickable { showingNotices = true }.testTag("licenses:third_party_notices"),
                )
            }
            if (entries.isEmpty()) {
                item { RouteEmpty("licenses", R.string.licenses_empty) }
            } else {
                items(entries, key = { "${it.name}@${it.version}" }) { entry ->
                    ListItem(
                        headlineContent = { Text(entry.name) },
                        supportingContent = { Text(entry.supportingText) },
                        modifier = Modifier.testTag("licenses:${entry.name}"),
                    )
                }
            }
        }
    }
    if (showingNotices) {
        AlertDialog(
            onDismissRequest = { showingNotices = false },
            title = { Text(stringResource(R.string.about_third_party_notices)) },
            text = {
                Box(Modifier.verticalScroll(rememberScrollState()).testTag("licenses:third_party_notices:text")) {
                    Text(notices())
                }
            },
            confirmButton = {
                TextButton(onClick = { showingNotices = false }, modifier = Modifier.testTag("licenses:third_party_notices:confirm")) {
                    Text(stringResource(R.string.action_confirm))
                }
            },
        )
    }
}

@Composable
fun BackButton(tag: String, @StringRes description: Int, back: () -> Unit) {
    IconButton(onClick = back, modifier = Modifier.testTag("$tag:back")) {
        Icon(painterResource(R.drawable.ic_arrow_back), stringResource(description))
    }
}

