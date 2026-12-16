package com.harnessgeek.ui.settings

import androidx.annotation.StringRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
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
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import com.harnessgeek.ui.R
import com.harnessgeek.ui.common.RouteEmpty
import com.harnessgeek.ui.product.about.LicenseEntry

@Composable
@OptIn(ExperimentalMaterial3Api::class)
fun LicensesRoute(entries: List<LicenseEntry>, notices: () -> String, back: () -> Unit) {
    var showingNotices by rememberSaveable { mutableStateOf(false) }
    Scaffold(
        modifier = Modifier.testTag("route:Licenses"),
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.licenses_title)) },
                navigationIcon = { BackButton("route:Licenses", R.string.action_back, back) },
            )
        },
    ) { padding ->
        LazyColumn(Modifier.fillMaxSize(), contentPadding = padding) {
            item(key = "licenses:notices", contentType = "notices") {
                ListItem(
                    headlineContent = { Text(stringResource(R.string.about_third_party_notices)) },
                    leadingContent = { Icon(painterResource(R.drawable.ic_description), contentDescription = null) },
                    modifier = Modifier.clickable { showingNotices = true }.testTag("licenses:third_party_notices"),
                )
            }
            if (entries.isEmpty()) {
                item(key = "licenses:empty", contentType = "empty") { RouteEmpty("licenses", R.string.licenses_empty) }
            } else {
                items(entries.size, key = { idx -> "${entries[idx].name}@${entries[idx].version}#$idx" }, contentType = { "license" }) { idx ->
                    val entry = entries[idx]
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
        val noticeText = remember(notices) { notices() }
        AlertDialog(
            onDismissRequest = { showingNotices = false },
            title = { Text(stringResource(R.string.about_third_party_notices)) },
            text = {
                Box(Modifier.verticalScroll(rememberScrollState()).testTag("licenses:third_party_notices:text")) {
                    SelectionContainer { Text(noticeText) }
                }
            },
            confirmButton = {
                TextButton(onClick = { showingNotices = false }, modifier = Modifier.testTag("licenses:third_party_notices:confirm")) {
                    Text(stringResource(R.string.action_close))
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

