# smarterterm's shell integration for fish.
#
# fish reads this from a directory that smarterterm puts on XDG_DATA_DIRS, so none of your own
# files is edited. It tells the terminal where each prompt starts, where a command's output
# starts, how the command ended and which directory the shell is in (OSC 133 and OSC 7).
# fish 4.0 and later says all of that itself; there this file only tidies up after itself.

# The directory was only needed to get here: programs started from fish should not see it.
if set -q __st_fish_dir
    set -l kept
    for dir in (string split : -- "$XDG_DATA_DIRS")
        test "$dir" = "$__st_fish_dir"; or set -a kept $dir
    end
    if set -q __st_fish_had_dirs
        set -gx XDG_DATA_DIRS (string join : -- $kept)
    else
        set -e XDG_DATA_DIRS
    end
    set -e __st_fish_dir
    set -e __st_fish_had_dirs
end

status is-interactive; or return
set -q __st_integrated; and return
set -g __st_integrated 1
test (string match -r '^[0-9]+' -- $version) -ge 4; and return

# Before every prompt: the working directory, then the start of the prompt.
function __st_mark_prompt --on-event fish_prompt
    # The end of the prompt is where typing starts. The prompt is whatever fish_prompt prints,
    # so that function is wrapped; not until a prompt is about to be drawn, because your own
    # configuration, read after this file, is what sets it.
    if not functions -q __st_user_prompt
        functions -c fish_prompt __st_user_prompt
        function fish_prompt
            __st_user_prompt
            printf '\e]133;B\a'
        end
    end
    printf '\e]7;file://%s%s\a' $hostname (string escape --style=url -- $PWD)
    printf '\e]133;A\a'
end

# A command was read and is about to run: its output starts here. Not sent for an empty line.
function __st_mark_output --on-event fish_preexec
    printf '\e]133;C\a'
end

# The command ended; $status is still its own.
function __st_mark_end --on-event fish_postexec
    printf '\e]133;D;%s\a' $status
end
