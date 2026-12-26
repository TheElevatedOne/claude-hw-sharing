# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_cc_hw_global_optspecs
    string join \n h/help V/version
end

function __fish_cc_hw_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_cc_hw_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_cc_hw_using_subcommand
    set -l cmd (__fish_cc_hw_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c cc-hw -n "__fish_cc_hw_needs_command" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -s V -l version -d 'Print version'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "status" -d 'Free RAM, load, GPU, what is booked, which session runs what, who waits'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "wait" -d 'Block until the job that was refused can start (run it in background)'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "quiet" -d 'Nobody else starts jobs meanwhile, e.g. to measure frame times (at most 20 minutes)'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "claim" -d 'Announce a job the hook cannot see'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "more" -d 'More RAM for jobs than the cap, for a session that runs alone; the user is asked first'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "done" -d 'Give up quiet, claims and the place in the queue; `done ram` gives back the extra RAM'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "hook" -d 'The hook of Claude Code: reads the hook input on stdin'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "install" -d 'Set up the RAM cap, the config and the Claude Code plugin; shows what it changes first'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "uninstall" -d 'Remove everything `install` set up'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "doctor" -d 'Check cgroups, GPU counters, hooks and versions'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "import" -d 'Take over the learned numbers of the `hw` script from its history.json'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "classify" -d 'Show what the hook makes of a command'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "completions" -d 'Print the completion script of a shell'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "follow" -d 'Stays with one job until it is over (started by the hook)'
complete -c cc-hw -n "__fish_cc_hw_needs_command" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand status" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand wait" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand quiet" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand claim" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand more" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand done" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand hook" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand install" -l from -d 'Take the plugin from this checkout and not from GitHub' -r -F
complete -c cc-hw -n "__fish_cc_hw_using_subcommand install" -l dry-run -d 'Only show what would change'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand install" -s y -l yes -d 'Do not ask before changing'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand install" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand uninstall" -l dry-run -d 'Only show what would change'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand uninstall" -s y -l yes -d 'Do not ask before changing'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand uninstall" -l keep-data -d 'Keep the config and the learned numbers'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand uninstall" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand doctor" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand import" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand classify" -l cwd -d 'The directory the command would run in' -r -F
complete -c cc-hw -n "__fish_cc_hw_using_subcommand classify" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand completions" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand follow" -s h -l help -d 'Print help'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "status" -d 'Free RAM, load, GPU, what is booked, which session runs what, who waits'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "wait" -d 'Block until the job that was refused can start (run it in background)'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "quiet" -d 'Nobody else starts jobs meanwhile, e.g. to measure frame times (at most 20 minutes)'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "claim" -d 'Announce a job the hook cannot see'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "more" -d 'More RAM for jobs than the cap, for a session that runs alone; the user is asked first'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "done" -d 'Give up quiet, claims and the place in the queue; `done ram` gives back the extra RAM'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "hook" -d 'The hook of Claude Code: reads the hook input on stdin'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "install" -d 'Set up the RAM cap, the config and the Claude Code plugin; shows what it changes first'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "uninstall" -d 'Remove everything `install` set up'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "doctor" -d 'Check cgroups, GPU counters, hooks and versions'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "import" -d 'Take over the learned numbers of the `hw` script from its history.json'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "classify" -d 'Show what the hook makes of a command'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "completions" -d 'Print the completion script of a shell'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "follow" -d 'Stays with one job until it is over (started by the hook)'
complete -c cc-hw -n "__fish_cc_hw_using_subcommand help; and not __fish_seen_subcommand_from status wait quiet claim more done hook install uninstall doctor import classify completions follow help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
