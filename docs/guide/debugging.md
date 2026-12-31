# Debugging Cheby programs

`cheby build --debug-info` writes the variables of a program with their types into the executable, and with them the formatters that print Cheby's values. What a debugger needs to load them:

| Debugger                   | Setting                                                                                             |
| -------------------------- | --------------------------------------------------------------------------------------------------- |
| gdb                        | `add-auto-load-safe-path DIR` in `~/.gdbinit`, with the directory of the executable                 |
| lldb on macOS              | `settings set target.load-script-from-symbol-file true` in `~/.lldbinit`                            |
| lldb on Linux              | `cheby debugger-script lldb > ~/cheby.py`, then `command script import ~/cheby.py` in `~/.lldbinit` |
| Visual Studio, WinDbg, cdb | none                                                                                                |
