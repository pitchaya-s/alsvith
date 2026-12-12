"""Run with uv run --no-project --with pexpect --with pyte python FILE BINARY."""

import http.server
from pathlib import Path
import sys
import tempfile
import threading

sys.dont_write_bytecode = True

from terminal.agents import reviewed_delegation
from terminal.background import supervised_queue
from terminal.budgets import model_budgets
from terminal.child_activity import expire_child_approvals, local_child_approvals, supervise_child_approvals
from terminal.combined_rewind import combined_rewind
from terminal.commands import command_journeys
from terminal.composer import composer_journeys
from terminal.context import compaction_recovery, manual_compaction, provider_overflow
from terminal.conversation_revisions import conversation_revisions
from terminal.customization import customization_journeys
from terminal.delegated_worktrees import recover_child_worktree, writable_child_worktrees
from terminal.effort import reasoning_effort
from terminal.edit_restore import history_limits, restored_history
from terminal.edit_restore_ui import interactive_restore
from terminal.extensions import edit_session_extensions
from terminal.event_automation import event_automation_journeys
from terminal.file_monitors import file_monitor_journeys
from terminal.finish_checks import finish_check_in_terminal
from terminal.fixture import Fixture
from terminal.gateway import control_socket
from terminal.goal_catalog import goal_catalog_upgrade
from terminal.goal_dependencies import dependent_goals
from terminal.goal_mcp import goal_mcp
from terminal.goal_reports import goal_report_journeys
from terminal.goal_verification import artifact_verification
from terminal.goals import persistent_goals
from terminal.launch import launch_journeys
from terminal.displays import display_presets, scroll_live_reply
from terminal.layouts import contextual_picker, responsive_layouts, welcome_layout
from terminal.mcp_prompts import mcp_prompt_journeys
from terminal.status_line import status_line_journeys
from terminal.changes import change_journeys, code_review_recovery
from terminal.processes import process_journeys
from terminal.find import find_journeys
from terminal.mcp import managed_connections, profile_connections
from terminal.mcp_catalog import stdio_catalog_refresh
from terminal.mcp_catalog_http import http_catalog_refresh
from terminal.onboarding import add_provider, first_launch, setup
from terminal.panels import docked_panel_focus
from terminal.patches import patch_journeys
from terminal.pause import pause_running_turn
from terminal.plan_review import plan_backend, plan_recovery, plan_socket, plan_terminal
from terminal.planning import planning_turn
from terminal.queue_connections import queue_connections
from terminal.queued_approvals import queued_approvals
from terminal.queued_tools import queued_local_tools, queued_mcp_tools
from terminal.questions import delegated_question, operator_backend, operator_terminal
from terminal.reasoning import reasoning_summaries
from terminal.recovery import (
    committed_edit_recovery, paused_supervisor_recovery, uncertain_effect_recovery, workflow_recovery,
)
from terminal.recovery_limits import recovery_limits
from terminal.schedules import schedule_journeys
from terminal.rendering import (
    configurable_markup, nested_markdown_fences, scrolling_and_tables, tables_and_clipboard,
)
from terminal.reusable_approvals import reusable_edits_socket, reusable_request, reusable_scans, reusable_terminal
from terminal.sessions import durable_followup, long_history_search, session_search
from terminal.session_forks import fork_sessions
from terminal.session_organization import session_organization
from terminal.session_presets import session_presets, stale_admission
from terminal.session_transfer import session_transfer
from terminal.pictures import picture_journeys
from terminal.search import search_journeys
from terminal.shell import shell_journeys
from terminal.themes import theme_journeys
from terminal.skills import profile_skill_groups, skill_discovery, skill_library
from terminal.stdio_mcp import stdio_connections
from terminal.steering import steer_running_turn
from terminal.supervisor_mcp import discovery_timeout, supervisor_mcp
from terminal.supervised_terminal import recover_attached_terminal, run_detached_from_terminal
from terminal.todo import todo_journeys
from terminal.tool_streaming import tool_call_streaming
from terminal.tool_permissions import input_policy_journeys, invalid_input_policies
from terminal.tool_presets import session_tool_presets
from terminal.tools import (
    approval_profiles, default_policy_cycle, parallel_reads_and_review, workspace_tool_access,
)
from terminal.watch import cancel_dispatched_integration, reattach_during_review
from terminal.window import window_journeys
from terminal.workspace import large_workspace_source
from terminal.workspace_checkpoints import workspace_checkpoints
from terminal.workspace_rewind import workspace_rewinds
from terminal.workspace_redo import workspace_redos
from terminal.workspace_defaults import workspace_defaults
from terminal.workspace_paths import path_policy_child, path_policy_queue, path_policy_recovery, path_policy_terminal
from terminal.worktrees import named_worktree_session
from terminal.workflows import workflow_journeys
from terminal.workflow_artifacts import workflow_artifacts
from terminal.workflow_branches import workflow_branch_journeys
from terminal.lua_tools import lua_tool_journeys
from terminal.agent_selection import profile_agent_selection
from terminal.view_bindings import scoped_view_bindings
from terminal.skill_presets import skill_presets
from terminal.mcp_presets import mcp_presets
from terminal.mcp_search import deferred_mcp_tools
from terminal.mcp_session import http_session_expiration
from terminal.session_targets import session_targets
from terminal.session_restorations import inherited_restorations
from terminal.sibling_agents import (
    cancel_sibling_agents, hold_sibling_agents, parallel_sibling_agents, recover_sibling_agents,
    steer_sibling_review,
)


def main():
    with tempfile.TemporaryDirectory(prefix="alsvith-product-") as temporary:
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            setup(Path(temporary), server.server_port)
            first_launch(Path(temporary), server.server_port)
            add_provider(Path(temporary), server.server_port)
            session_search(Path(temporary), server.server_port)
            durable_followup(Path(temporary), server.server_port)
            reattach_during_review(Path(temporary), server.server_port)
            cancel_dispatched_integration(Path(temporary))
            long_history_search(Path(temporary), server.server_port)
            scrolling_and_tables(Path(temporary), server.server_port)
            configurable_markup(Path(temporary), server.server_port)
            tables_and_clipboard(Path(temporary), server.server_port)
            nested_markdown_fences(Path(temporary), server.server_port)
            welcome_layout(Path(temporary), server.server_port)
            contextual_picker(Path(temporary), server.server_port)
            display_presets(Path(temporary), server.server_port)
            scroll_live_reply(Path(temporary))
            responsive_layouts(Path(temporary), server.server_port)
            docked_panel_focus(Path(temporary))
            operator_backend(Path(temporary))
            operator_terminal(Path(temporary))
            delegated_question(Path(temporary))
            reasoning_effort(Path(temporary), server.server_port)
            reasoning_summaries(Path(temporary))
            tool_call_streaming(Path(temporary))
            steer_running_turn(Path(temporary))
            finish_check_in_terminal(Path(temporary))
            planning_turn(Path(temporary))
            plan_backend(Path(temporary))
            plan_recovery(Path(temporary))
            plan_terminal(Path(temporary))
            plan_socket(Path(temporary))
            pause_running_turn(Path(temporary))
            committed_edit_recovery(Path(temporary))
            uncertain_effect_recovery(Path(temporary))
            paused_supervisor_recovery(Path(temporary))
            workflow_recovery(Path(temporary))
            recovery_limits(Path(temporary))
            model_budgets(Path(temporary))
            persistent_goals(Path(temporary))
            dependent_goals(Path(temporary))
            artifact_verification(Path(temporary))
            goal_report_journeys(Path(temporary))
            workflow_journeys(Path(temporary))
            workflow_artifacts(Path(temporary))
            workflow_branch_journeys(Path(temporary))
            schedule_journeys(Path(temporary))
            file_monitor_journeys(Path(temporary))
            event_automation_journeys(Path(temporary))
            compaction_recovery(Path(temporary), server.server_port)
            provider_overflow(Path(temporary), server.server_port)
            manual_compaction(Path(temporary), server.server_port)
            parallel_reads_and_review(Path(temporary), server.server_port)
            lua_tool_journeys(Path(temporary))
            profile_agent_selection(Path(temporary))
            scoped_view_bindings(Path(temporary))
            session_presets(Path(temporary))
            stale_admission(Path(temporary))
            session_targets(Path(temporary))
            fork_sessions(Path(temporary))
            conversation_revisions(Path(temporary))
            combined_rewind(Path(temporary))
            session_organization(Path(temporary))
            session_transfer(Path(temporary))
            inherited_restorations(Path(temporary))
            session_tool_presets(Path(temporary))
            skill_presets(Path(temporary))
            mcp_presets(Path(temporary))
            queued_approvals(Path(temporary))
            queued_local_tools(Path(temporary))
            queued_mcp_tools(Path(temporary))
            deferred_mcp_tools(Path(temporary))
            queue_connections(Path(temporary))
            supervisor_mcp(Path(temporary))
            discovery_timeout(Path(temporary))
            goal_mcp(Path(temporary))
            goal_catalog_upgrade(Path(temporary))
            http_session_expiration(Path(temporary))
            stdio_catalog_refresh(Path(temporary))
            http_catalog_refresh(Path(temporary))
            default_policy_cycle(Path(temporary), server.server_port)
            reusable_terminal(Path(temporary))
            reusable_request(Path(temporary))
            reusable_edits_socket(Path(temporary))
            reusable_scans(Path(temporary))
            approval_profiles(Path(temporary), server.server_port)
            workspace_tool_access(Path(temporary), server.server_port)
            workspace_defaults(Path(temporary))
            named_worktree_session(Path(temporary), server.server_port)
            path_policy_terminal(Path(temporary))
            path_policy_queue(Path(temporary))
            path_policy_child(Path(temporary))
            path_policy_recovery(Path(temporary))
            patch_journeys(Path(temporary))
            restored_history(Path(temporary) / "edit-restore")
            interactive_restore(Path(temporary) / "edit-restore-ui")
            workspace_rewinds(Path(temporary))
            workspace_redos(Path(temporary))
            workspace_checkpoints(Path(temporary))
            history_limits(Path(temporary))
            input_policy_journeys(Path(temporary))
            invalid_input_policies(Path(temporary))
            supervised_queue(Path(temporary), server.server_port)
            control_socket(Path(temporary), server.server_port)
            run_detached_from_terminal(Path(temporary))
            recover_attached_terminal(Path(temporary))
            reviewed_delegation(Path(temporary), server.server_port)
            writable_child_worktrees(Path(temporary))
            recover_child_worktree(Path(temporary))
            parallel_sibling_agents(Path(temporary))
            local_child_approvals(Path(temporary))
            supervise_child_approvals(Path(temporary))
            expire_child_approvals(Path(temporary))
            cancel_sibling_agents(Path(temporary))
            hold_sibling_agents(Path(temporary))
            steer_sibling_review(Path(temporary))
            recover_sibling_agents(Path(temporary))
            large_workspace_source(Path(temporary), server.server_port)
            customization_journeys(Path(temporary), server.server_port)
            composer_journeys(Path(temporary), server.server_port)
            window_journeys(Path(temporary), server.server_port)
            todo_journeys(Path(temporary), server.server_port)
            launch_journeys(Path(temporary), server.server_port)
            command_journeys(Path(temporary), server.server_port)
            shell_journeys(Path(temporary), server.server_port)
            picture_journeys(Path(temporary), server.server_port)
            search_journeys(Path(temporary), server.server_port)
            theme_journeys(Path(temporary), server.server_port)
            mcp_prompt_journeys(Path(temporary), server.server_port)
            status_line_journeys(Path(temporary), server.server_port)
            change_journeys(Path(temporary), server.server_port)
            code_review_recovery(Path(temporary))
            process_journeys(Path(temporary), server.server_port)
            find_journeys(Path(temporary), server.server_port)
            managed_connections(Path(temporary), server.server_port)
            profile_connections(Path(temporary), server.server_port)
            stdio_connections(Path(temporary), server.server_port)
            skill_library(Path(temporary), server.server_port)
            skill_discovery(Path(temporary), server.server_port)
            profile_skill_groups(Path(temporary), server.server_port)
            edit_session_extensions(Path(temporary), server.server_port)
            server.shutdown()

if __name__ == "__main__":
    main()
