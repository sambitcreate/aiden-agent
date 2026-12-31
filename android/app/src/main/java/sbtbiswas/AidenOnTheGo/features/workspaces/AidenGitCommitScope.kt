package sbtbiswas.AidenOnTheGo.features.workspaces

import androidx.annotation.PluralsRes
import androidx.annotation.StringRes
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.models.AidenGitFile
import sbtbiswas.AidenOnTheGo.models.AidenGitFileStatus

/** A plural notice under the review, resolved to text with the app's resources. */
data class AidenGitCommitScopeNotice(
    val count: Int,
    @param:PluralsRes val pluralRes: Int
)

/**
 * What a commit from the phone takes. Ports iOS `AidenGitCommitScope.swift`: the
 * computer commits a reviewed snapshot whole, either every change in it or only
 * what is already staged. [SELECTED_FILES] adds local per-file selection tracking
 * for review UIs that let the person choose a subset; it never invents a new
 * server scope.
 */
enum class AidenGitCommitScope(@param:StringRes val titleRes: Int) {
    ALL_CHANGES(R.string.git_scope_all),
    STAGED_ONLY(R.string.git_scope_staged),
    SELECTED_FILES(R.string.git_scope_selected);

    val id: String get() = name.lowercase()

    val stagedOnly: Boolean get() = this == STAGED_ONLY

    /** Only staged files can be committed on their own; with none staged the choice falls back to every change. */
    fun resolved(files: List<AidenGitFile>, selectedIds: Set<String> = emptySet()): AidenGitCommitScope =
        resolved(this, files, selectedIds)

    /** The ids of the files a commit in this scope takes. */
    fun includedIds(files: List<AidenGitFile>, selectedIds: Set<String> = emptySet()): Set<String> =
        includedIdsFor(this, files, selectedIds)

    /** The plural notice under the files when some are left out, or null when the commit takes them all. */
    fun noticeSpec(files: List<AidenGitFile>, selectedIds: Set<String> = emptySet()): AidenGitCommitScopeNotice? =
        noticeSpecFor(this, files, selectedIds)

    companion object {
        /** The two scopes the host accepts, in the order iOS offers them. */
        val hostScopes: List<AidenGitCommitScope> = listOf(ALL_CHANGES, STAGED_ONLY)

        /**
         * Only staged files can be committed on their own; with none staged the
         * choice falls back to every change, so the page never offers a commit
         * of nothing. A selected-files scope stays selected and lets validation
         * disable Commit until a file is marked, rather than silently taking all.
         */
        fun resolved(scope: AidenGitCommitScope, files: List<AidenGitFile>, selectedIds: Set<String> = emptySet()): AidenGitCommitScope =
            when (scope) {
                ALL_CHANGES -> ALL_CHANGES
                STAGED_ONLY -> if (hasStagedFiles(files)) STAGED_ONLY else ALL_CHANGES
                SELECTED_FILES -> SELECTED_FILES
            }

        fun hasStagedFiles(files: List<AidenGitFile>): Boolean = files.any { it.staged == true }

        fun hasSelectedFiles(files: List<AidenGitFile>, selectedIds: Set<String>): Boolean =
            selectedIds.isNotEmpty() && files.any { it.id in selectedIds }

        fun includedIdsFor(scope: AidenGitCommitScope, files: List<AidenGitFile>, selectedIds: Set<String> = emptySet()): Set<String> =
            when (resolved(scope, files, selectedIds)) {
                ALL_CHANGES -> files.mapTo(LinkedHashSet()) { it.id }
                STAGED_ONLY -> files.filter { it.staged == true }.mapTo(LinkedHashSet()) { it.id }
                SELECTED_FILES -> files.filter { it.id in selectedIds }.mapTo(LinkedHashSet()) { it.id }
            }

        fun noticeSpecFor(
            scope: AidenGitCommitScope,
            files: List<AidenGitFile>,
            selectedIds: Set<String> = emptySet()
        ): AidenGitCommitScopeNotice? {
            val resolved = resolved(scope, files, selectedIds)
            val included = includedIdsFor(resolved, files, selectedIds).size
            if (included >= files.size) return null
            val left = files.size - included
            return when (resolved) {
                ALL_CHANGES -> null
                STAGED_ONLY -> AidenGitCommitScopeNotice(left, R.plurals.git_scope_leave_out_staged)
                SELECTED_FILES -> AidenGitCommitScopeNotice(left, R.plurals.git_scope_leave_out_selected)
            }
        }
    }
}

/** Tracks a scope choice with the files marked in [SELECTED_FILES], resolved against the live review. */
data class AidenGitCommitSelection(
    val scope: AidenGitCommitScope = AidenGitCommitScope.ALL_CHANGES,
    val selectedIds: Set<String> = emptySet()
) {
    fun resolved(files: List<AidenGitFile>): AidenGitCommitSelection {
        val validIds = files.mapTo(HashSet()) { it.id }
        val validSelection = selectedIds.filterTo(LinkedHashSet()) { it in validIds }
        return AidenGitCommitSelection(
            scope = AidenGitCommitScope.resolved(scope, files, validSelection),
            selectedIds = validSelection
        )
    }

    fun includedIds(files: List<AidenGitFile>): Set<String> =
        scope.includedIds(files, selectedIds)

    fun noticeSpec(files: List<AidenGitFile>): AidenGitCommitScopeNotice? =
        scope.noticeSpec(files, selectedIds)

    fun withScope(nextScope: AidenGitCommitScope, files: List<AidenGitFile>): AidenGitCommitSelection =
        AidenGitCommitSelection(nextScope, selectedIds).resolved(files)

    fun toggleFile(fileId: String, files: List<AidenGitFile>): AidenGitCommitSelection {
        val current = includedIds(files)
        val next = if (fileId in current) current - fileId else current + fileId
        return AidenGitCommitSelection(AidenGitCommitScope.SELECTED_FILES, next).resolved(files)
    }

    fun canCommit(message: String, files: List<AidenGitFile>): Boolean =
        AidenGitReviewRules.canCommitFiles(message, includedIds(files), files)
}

/** Semantic tone for a changed file's label. Mirrors iOS `AidenGitReviewFile.Change.tone`. */
enum class AidenGitReviewTone { NEUTRAL, SUCCESS, DANGER, WARNING }

/** A changed file on the Git review page, ported from iOS `AidenGitReviewFile`. */
data class AidenGitReviewFile(
    val id: String,
    val path: String,
    val change: Change,
    val additions: Int?,
    val deletions: Int?
) {
    enum class Change(@param:StringRes val titleRes: Int, val tone: AidenGitReviewTone) {
        ADDED(R.string.git_change_added, AidenGitReviewTone.SUCCESS),
        MODIFIED(R.string.git_change_modified, AidenGitReviewTone.NEUTRAL),
        DELETED(R.string.git_change_deleted, AidenGitReviewTone.DANGER),
        RENAMED(R.string.git_change_renamed, AidenGitReviewTone.NEUTRAL),
        UNTRACKED(R.string.git_change_new, AidenGitReviewTone.SUCCESS),
        CONFLICTED(R.string.git_change_conflict, AidenGitReviewTone.WARNING);

        companion object {
            fun from(status: AidenGitFileStatus): Change = when (status) {
                AidenGitFileStatus.ADDED -> ADDED
                AidenGitFileStatus.MODIFIED -> MODIFIED
                AidenGitFileStatus.DELETED -> DELETED
                AidenGitFileStatus.RENAMED -> RENAMED
                AidenGitFileStatus.UNTRACKED -> UNTRACKED
                AidenGitFileStatus.CONFLICTED -> CONFLICTED
            }
        }
    }

    constructor(path: String, change: Change, additions: Int?, deletions: Int?) :
        this(id = path, path = path, change = change, additions = additions, deletions = deletions)

    val fileName: String get() = path.substringAfterLast('/')
    val folder: String? get() = path.substringBeforeLast('/', missingDelimiterValue = "").takeIf { it.isNotEmpty() }

    companion object {
        fun from(file: AidenGitFile): AidenGitReviewFile = AidenGitReviewFile(
            id = file.id,
            path = file.displayPath,
            change = Change.from(file.status),
            additions = file.additions,
            deletions = file.deletions
        )
    }
}

/** Rules shared by the review page, comparison sheet and commit sheet, ported from iOS `AidenGitReviewScreen`. */
object AidenGitReviewRules {
    data class LineTotals(val additions: Int, val deletions: Int)

    fun reviewFiles(files: List<AidenGitFile>): List<AidenGitReviewFile> =
        files.map(AidenGitReviewFile::from)

    /** Commit needs a non-blank message and at least one included file, matched by id rather than path. */
    fun canCommit(message: String, included: Set<String>, files: List<AidenGitReviewFile>): Boolean =
        message.trim().isNotEmpty() && files.any { it.id in included }

    fun canCommitFiles(message: String, included: Set<String>, files: List<AidenGitFile>): Boolean =
        canCommit(message, included, reviewFiles(files))

    /** Included files' line totals, or null when none of them was counted, so unknown size never reads as "+0 -0". */
    fun totals(files: List<AidenGitReviewFile>): LineTotals? {
        val counted = files.filter { it.additions != null || it.deletions != null }
        if (counted.isEmpty()) return null
        return LineTotals(
            additions = counted.sumOf { it.additions ?: 0 },
            deletions = counted.sumOf { it.deletions ?: 0 }
        )
    }

    fun totalsForFiles(files: List<AidenGitFile>): LineTotals? = totals(reviewFiles(files))
}
