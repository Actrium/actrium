require 'pathname'

# CocoaPods 1.16 can intermittently pass a valid pnpm-backed Pathname to
# Pathname#realdirpath and still raise "path name contains null byte" while
# generating file references. Fall back to the already-normalized absolute
# path only for that known failure; preserve every other filesystem error.
class ::Pathname
  unless method_defined?(:actrium_realdirpath_without_pnpm_workaround)
    alias_method :actrium_realdirpath_without_pnpm_workaround, :realdirpath

    def realdirpath(base_directory = nil)
      actrium_realdirpath_without_pnpm_workaround(base_directory)
    rescue ArgumentError => error
      raise unless error.message.include?('null byte')

      expand_path(base_directory)
    end
  end
end
