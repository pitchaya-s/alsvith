"""Run the Linux file and history fault journeys against a built alsvth binary."""

from pathlib import Path
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True

from terminal.combined_rewind_faults import combined_rewind_faults
from terminal.conversation_faults import conversation_faults
from terminal.edit_restore_faults import restore_faults
from terminal.workspace_checkpoint_faults import checkpoint_faults
from terminal.workspace_redo_faults import redo_faults
from terminal.workspace_rewind_faults import rewind_faults


if __name__ == "__main__":
    with TemporaryDirectory(prefix="alsvith-edit-faults-") as directory:
        restore_faults(Path(directory))
        rewind_faults(Path(directory))
        redo_faults(Path(directory))
        checkpoint_faults(Path(directory))
        conversation_faults(Path(directory))
        combined_rewind_faults(Path(directory))
